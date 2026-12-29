import { useEffect, useState } from "preact/hooks";
import { PawSoulLogo } from "./Logo";

interface ConnectionSnapshot {
  state: string;
  is_connected: boolean;
  is_logged_in: boolean;
  username: string;
  server_address: string;
  listen_port: number | null;
  last_error: string | null;
  last_connected_at: string | null;
  last_disconnect_at: string | null;
  consecutive_empty_searches: number;
  reconnect_attempts: number;
  disconnects_displaced: number;
  disconnects_dropped: number;
  disconnects_login_rejected: number;
}

interface ShareSummary {
  roots: string[];
  files: number;
  folders: number;
  total_bytes: number;
  last_sync: string | null;
  watching: boolean;
  inotify_events: number;
  resyncs: number;
}

interface FileTransfer {
  id: string;
  username: string;
  direction: string;
  filename: string;
  size: number;
  bytesTransferred: number;
  bytesRemaining: number;
  percentComplete: number;
  averageSpeed: number;
  state: string;
  exception?: string;
  queuePosition?: number;
}

interface UserTransfers {
  username: string;
  directories: { directory: string; fileCount: number; files: FileTransfer[] }[];
}

interface SearchState {
  id: string;
  searchText: string;
  state: string;
  isComplete: boolean;
  responseCount: number;
  fileCount: number;
  startedAt: string;
}

interface SearchFile {
  filename: string;
  size: number;
  bitRate?: number;
  bitDepth?: number;
  sampleRate?: number;
  length?: number;
}

interface SearchResponse {
  username: string;
  hasFreeUploadSlot: boolean;
  uploadSpeed: number;
  queueLength: number;
  files: SearchFile[];
}

interface EventRow {
  id: number;
  ts: string;
  level: string;
  kind: string;
  message: string;
}

interface StatusPayload {
  version: string;
  uptimeSecs: number;
  connection: ConnectionSnapshot;
  shares: ShareSummary;
  downloads: UserTransfers[];
  uploads: UserTransfers[];
  searches: SearchState[];
  events: EventRow[];
  discordConfigured: boolean;
}

interface LocalShareFile {
  virtualPath: string;
  size: number;
}

interface ShareSearchPage {
  total: number;
  page: number;
  perPage: number;
  files: LocalShareFile[];
}

type Tab = "overview" | "downloads" | "uploads" | "shares" | "searches";
type SortBy = "speed" | "files" | "queue";

function fmtBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  const units = ["KiB", "MiB", "GiB", "TiB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(1)} ${units[i]}`;
}

function fmtSpeed(bps: number): string {
  return bps > 0 ? `${fmtBytes(bps)}/s` : "-";
}

function fmtUptime(secs: number): string {
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  if (d > 0) return `${d}d ${h}h ${m}m`;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m ${secs % 60}s`;
}

function fmtSpecs(f: SearchFile): string {
  const parts: string[] = [];
  if (f.bitDepth && f.sampleRate) {
    parts.push(`${f.bitDepth}b/${(f.sampleRate / 1000).toFixed(1)}kHz`);
  } else if (f.bitRate) {
    parts.push(`${f.bitRate} kbps`);
  }
  if (f.length) {
    const m = Math.floor(f.length / 60);
    const s = f.length % 60;
    parts.push(`${m}:${s.toString().padStart(2, "0")}`);
  }
  return parts.join(" · ");
}

function folderFormatBadge(files: SearchFile[]): string {
  const exts = new Set<string>();
  for (const f of files) {
    const dot = f.filename.lastIndexOf(".");
    if (dot >= 0) exts.add(f.filename.slice(dot + 1).toUpperCase());
  }
  if (exts.size === 1) return [...exts][0];
  if (exts.has("FLAC")) return "FLAC+";
  if (exts.has("MP3")) return "MP3+";
  return "MIX";
}

function dirOf(filename: string): string {
  const idx = Math.max(filename.lastIndexOf("\\"), filename.lastIndexOf("/"));
  return idx >= 0 ? filename.slice(0, idx) : "";
}

function baseOf(filename: string): string {
  const idx = Math.max(filename.lastIndexOf("\\"), filename.lastIndexOf("/"));
  return idx >= 0 ? filename.slice(idx + 1) : filename;
}

function flattenTransfers(users: UserTransfers[]): FileTransfer[] {
  const out: FileTransfer[] = [];
  for (const u of users) {
    for (const d of u.directories) {
      for (const f of d.files) out.push(f);
    }
  }
  return out;
}

function humanTransferState(state: string, queuePosition?: number): { label: string; cls: string } {
  const s = state.toLowerCase();
  if (s.includes("succeeded")) return { label: "done", cls: "ok" };
  if (s.includes("inprogress")) return { label: "transferring", cls: "ok" };
  if (s.includes("queued")) {
    return { label: queuePosition ? `queued #${queuePosition}` : "queued", cls: "warn" };
  }
  if (s.includes("cancelled")) return { label: "cancelled", cls: "err" };
  if (s.includes("timedout")) return { label: "timed out", cls: "err" };
  if (s.includes("errored") || s.includes("rejected")) return { label: "failed", cls: "err" };
  return { label: state.toLowerCase(), cls: "" };
}

export function App() {
  const [tab, setTab] = useState<Tab>("overview");
  const [data, setData] = useState<StatusPayload | null>(null);
  const [wsOk, setWsOk] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const [shareQuery, setShareQuery] = useState("");
  const [sharePage, setSharePage] = useState(1);
  const [sharePerPage, setSharePerPage] = useState(50);
  const [shareData, setShareData] = useState<ShareSearchPage>({
    total: 0,
    page: 1,
    perPage: 50,
    files: [],
  });

  // Per-tab pagination
  const [eventsPage, setEventsPage] = useState(1);
  const [searchPage, setSearchPage] = useState(1);
  const [dlPage, setDlPage] = useState(1);
  const [ulPage, setUlPage] = useState(1);

  // Search workbench state
  const [searchInput, setSearchInput] = useState("");
  const [selectedSearchId, setSelectedSearchId] = useState<string | null>(null);
  const [searchResponses, setSearchResponses] = useState<SearchResponse[]>([]);
  const [respFilter, setRespFilter] = useState("");
  const [flacOnly, setFlacOnly] = useState(false);
  const [freeSlotsOnly, setFreeSlotsOnly] = useState(false);
  const [sortBy, setSortBy] = useState<SortBy>("speed");
  const [expandedFolders, setExpandedFolders] = useState<Record<string, boolean>>({});

  const refreshStatus = () => {
    fetch("/api/pawsoul/status")
      .then((r) => r.json())
      .then((d: StatusPayload) => {
        setData(d);
        setSelectedSearchId((cur) => {
          if (cur && d.searches.some((s) => s.id === cur)) return cur;
          return d.searches[0]?.id ?? null;
        });
      })
      .catch(() => {});
  };

  useEffect(() => {
    let closed = false;
    let ws: WebSocket | null = null;

    const connect = () => {
      if (closed) return;
      const proto = location.protocol === "https:" ? "wss:" : "ws:";
      ws = new WebSocket(`${proto}//${location.host}/api/ws`);
      ws.onopen = () => setWsOk(true);
      ws.onmessage = (ev) => {
        try {
          const d: StatusPayload = JSON.parse(ev.data);
          setData(d);
          setSelectedSearchId((cur) => {
            if (cur && d.searches.some((s) => s.id === cur)) return cur;
            return d.searches[0]?.id ?? null;
          });
        } catch {
          // ignore malformed frame
        }
      };
      ws.onclose = () => {
        setWsOk(false);
        if (!closed) setTimeout(connect, 2000);
      };
    };

    refreshStatus();
    connect();
    return () => {
      closed = true;
      ws?.close();
    };
  }, []);

  useEffect(() => {
    if (tab !== "shares") return;
    const t = setTimeout(() => {
      fetch(
        `/api/pawsoul/shares/search?q=${encodeURIComponent(shareQuery)}&page=${sharePage}&per_page=${sharePerPage}`,
      )
        .then((r) => r.json())
        .then((res: ShareSearchPage) => setShareData(res))
        .catch(() => {});
    }, 150);
    return () => clearTimeout(t);
  }, [tab, shareQuery, sharePage, sharePerPage, data?.shares.resyncs]);

  useEffect(() => {
    setSearchPage(1);
  }, [selectedSearchId, respFilter, flacOnly, freeSlotsOnly, sortBy]);

  useEffect(() => {
    if (tab !== "searches" || !selectedSearchId) {
      setSearchResponses([]);
      return;
    }
    const load = () => {
      fetch(`/api/pawsoul/searches/${encodeURIComponent(selectedSearchId)}/responses`)
        .then((r) => (r.ok ? r.json() : []))
        .then((rows) => setSearchResponses(rows))
        .catch(() => {});
    };
    load();
    const timer = setInterval(load, 2000);
    return () => clearInterval(timer);
  }, [tab, selectedSearchId]);

  const flash = (msg: string) => {
    setToast(msg);
    setTimeout(() => setToast((cur) => (cur === msg ? null : cur)), 3500);
  };

  const triggerAction = async (path: string, okMsg: string) => {
    const res = await fetch(path, { method: "POST" });
    if (res.ok) {
      flash(okMsg);
      refreshStatus();
    } else {
      flash(`error: ${await res.text()}`);
    }
  };

  const startManualSearch = async (e: Event) => {
    e.preventDefault();
    const q = searchInput.trim();
    if (!q) return;
    const res = await fetch("/api/pawsoul/searches", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ searchText: q, searchTimeout: 15000 }),
    });
    if (res.ok) {
      const created: SearchState = await res.json();
      setSearchInput("");
      setSelectedSearchId(created.id);
      setExpandedFolders({});
      flash(`searching for "${q}"`);
      refreshStatus();
    } else {
      flash(`search failed: ${await res.text()}`);
    }
  };

  const deleteSearch = async (id: string) => {
    const res = await fetch(`/api/pawsoul/searches/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
    if (res.ok) {
      if (selectedSearchId === id) setSelectedSearchId(null);
      flash("search removed");
      refreshStatus();
    }
  };

  const enqueueDownload = async (username: string, files: { filename: string; size: number }[]) => {
    const res = await fetch(`/api/pawsoul/downloads/${encodeURIComponent(username)}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(files),
    });
    if (res.ok) {
      flash(`queued ${files.length} file${files.length === 1 ? "" : "s"} from ${username}`);
      refreshStatus();
    } else {
      flash(`download failed: ${await res.text()}`);
    }
  };

  const cancelTransfer = async (kind: "downloads" | "uploads", username: string, id: string) => {
    const res = await fetch(
      `/api/pawsoul/${kind}/${encodeURIComponent(username)}/${encodeURIComponent(id)}?remove=true`,
      { method: "DELETE" },
    );
    if (res.ok) {
      flash(`${kind === "downloads" ? "download" : "upload"} removed`);
      refreshStatus();
    }
  };

  const toggleFolder = (key: string) => {
    setExpandedFolders((prev) => ({ ...prev, [key]: !prev[key] }));
  };

  if (!data) {
    return (
      <div class="shell">
        <div class="empty">connecting to pawsoul...</div>
      </div>
    );
  }

  const conn = data.connection;
  const dls = flattenTransfers(data.downloads);
  const ups = flattenTransfers(data.uploads);
  const dotCls = conn.is_logged_in ? "ok" : conn.is_connected ? "warn" : "err";

  // Group selected search responses by (username, folder).
  const filterTerms = respFilter.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const groupedFolders: {
    key: string;
    username: string;
    directory: string;
    hasFreeSlot: boolean;
    uploadSpeed: number;
    queueLength: number;
    totalBytes: number;
    format: string;
    files: SearchFile[];
  }[] = [];

  for (const r of searchResponses) {
    if (freeSlotsOnly && !r.hasFreeUploadSlot) continue;
    const byDir = new Map<string, SearchFile[]>();
    for (const f of r.files) {
      if (flacOnly && !f.filename.toLowerCase().endsWith(".flac")) continue;
      if (
        filterTerms.length > 0 &&
        !filterTerms.every((t) => `${r.username} ${f.filename}`.toLowerCase().includes(t))
      ) {
        continue;
      }
      const d = dirOf(f.filename);
      const list = byDir.get(d);
      if (list) list.push(f);
      else byDir.set(d, [f]);
    }
    for (const [directory, files] of byDir) {
      groupedFolders.push({
        key: `${r.username}::${directory}`,
        username: r.username,
        directory,
        hasFreeSlot: r.hasFreeUploadSlot,
        uploadSpeed: r.uploadSpeed,
        queueLength: r.queueLength,
        totalBytes: files.reduce((acc, f) => acc + f.size, 0),
        format: folderFormatBadge(files),
        files,
      });
    }
  }

  groupedFolders.sort((a, b) => {
    if (sortBy === "files") return b.files.length - a.files.length;
    if (sortBy === "queue") {
      if (a.hasFreeSlot !== b.hasFreeSlot) return a.hasFreeSlot ? -1 : 1;
      return a.queueLength - b.queueLength;
    }
    if (a.hasFreeSlot !== b.hasFreeSlot) return a.hasFreeSlot ? -1 : 1;
    return b.uploadSpeed - a.uploadSpeed;
  });

  return (
    <div class="shell">
      <header class="topbar">
        <div class="brand">
          <PawSoulLogo size={34} />
          <div>
            <div class="brand-name">pawsoul</div>
            <div class="brand-sub">
              v{data.version} · {conn.username} @ {conn.server_address}
              {conn.listen_port ? ` · :${conn.listen_port}` : ""}
            </div>
          </div>
        </div>
        <div class="status-strip">
          <span class="status-item">
            <span class={`dot ${dotCls}`} />
            {conn.is_logged_in ? "connected" : conn.state.toLowerCase()}
          </span>
          <span class="status-item">
            <span class={`dot ${wsOk ? "ok" : "warn"}`} />
            up {fmtUptime(data.uptimeSecs)}
          </span>
        </div>
      </header>

      <nav class="tabs">
        {(["overview", "searches", "downloads", "uploads", "shares"] as Tab[]).map((t) => (
          <button
            key={t}
            class={`tab ${tab === t ? "active" : ""}`}
            onClick={() => setTab(t)}
          >
            {t}
            {t === "downloads" && dls.length > 0 ? ` (${dls.length})` : ""}
            {t === "uploads" && ups.length > 0 ? ` (${ups.length})` : ""}
            {t === "searches" && data.searches.length > 0 ? ` (${data.searches.length})` : ""}
          </button>
        ))}
      </nav>

      {toast && <div class="toast">{toast}</div>}

      {tab === "overview" && (
        <>
          <div class="grid">
            <div class="card">
              <div class="card-label">Shared Library</div>
              <div class="card-val">{data.shares.files.toLocaleString()}</div>
              <div class="card-sub">
                {data.shares.folders.toLocaleString()} folders · {fmtBytes(data.shares.total_bytes)}
              </div>
            </div>
            <div class="card">
              <div class="card-label">inotify Watcher</div>
              <div class="card-val">{data.shares.watching ? "live" : "off"}</div>
              <div class="card-sub">
                {data.shares.inotify_events} fs events · {data.shares.resyncs} resyncs
              </div>
            </div>
            <div class="card">
              <div class="card-label">Session Health</div>
              <div class="card-val">
                {conn.disconnects_displaced + conn.disconnects_dropped + conn.disconnects_login_rejected}
              </div>
              <div class="card-sub">
                kicked {conn.disconnects_displaced} · dropped {conn.disconnects_dropped} · empty streak{" "}
                {conn.consecutive_empty_searches}
              </div>
            </div>
            <div class="card">
              <div class="card-label">Transfers</div>
              <div class="card-val">
                {dls.length}↓ / {ups.length}↑
              </div>
              <div class="card-sub">
                <a href="/metrics" target="_blank">
                  /metrics
                </a>{" "}
                · discord {data.discordConfigured ? "enabled" : "off"}
              </div>
            </div>
          </div>

          <div class="row">
            <button
              class="btn"
              onClick={() => triggerAction("/api/pawsoul/rescan", "share rescan triggered")}
            >
              rescan shares
            </button>
            <button
              class="btn"
              onClick={() => triggerAction("/api/pawsoul/reconnect", "reconnect triggered")}
            >
              reconnect soulseek
            </button>
            {data.discordConfigured && (
              <button
                class="btn"
                onClick={() => triggerAction("/api/pawsoul/test-webhook", "discord test sent")}
              >
                test discord webhook
              </button>
            )}
          </div>

          {conn.last_error && (
            <div class="banner err">
              <div class="card-label">Last Session Error</div>
              <div>{conn.last_error}</div>
            </div>
          )}

          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Time</th>
                  <th>Level</th>
                  <th>Kind</th>
                  <th>Message</th>
                </tr>
              </thead>
              <tbody>
                {paginate(data.events, eventsPage, 20).map((ev) => (
                  <tr key={ev.id}>
                    <td class="num">{ev.ts.slice(11, 19)}</td>
                    <td>
                      <span class={`tag ${ev.level === "error" ? "err" : ev.level === "warn" ? "warn" : "ok"}`}>
                        {ev.level}
                      </span>
                    </td>
                    <td>{ev.kind}</td>
                    <td>{ev.message}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <Pager
            page={eventsPage}
            total={data.events.length}
            perPage={20}
            onChange={setEventsPage}
          />
        </>
      )}

      {tab === "searches" && (
        <div class="workbench">
          <aside class="rail">
            <form class="rail-form" onSubmit={startManualSearch}>
              <input
                class="input"
                placeholder="new search..."
                value={searchInput}
                onInput={(e) => setSearchInput((e.target as HTMLInputElement).value)}
              />
              <button class="btn primary" type="submit">
                search
              </button>
            </form>
            <div class="rail-list">
              {data.searches.length === 0 ? (
                <div style={{ padding: "18px 12px", color: "var(--muted)", fontSize: "12px" }}>
                  no searches yet
                </div>
              ) : (
                data.searches.map((s) => (
                  <div
                    key={s.id}
                    class={`rail-item ${selectedSearchId === s.id ? "selected" : ""}`}
                    onClick={() => {
                      setSelectedSearchId(s.id);
                      setExpandedFolders({});
                    }}
                  >
                    <div style={{ minWidth: 0, flex: 1 }}>
                      <div class="rail-query" title={s.searchText}>
                        {s.searchText}
                      </div>
                      <div class="rail-meta">
                        <span>{s.isComplete ? "done" : "searching..."}</span>
                        <span>{s.responseCount} peers</span>
                        <span>{s.fileCount} files</span>
                      </div>
                    </div>
                    <button
                      class="rail-close"
                      title="remove search"
                      onClick={(e) => {
                        e.stopPropagation();
                        deleteSearch(s.id);
                      }}
                    >
                      ×
                    </button>
                  </div>
                ))
              )}
            </div>
          </aside>

          <section>
            <div class="pane-toolbar">
              <input
                class="input"
                placeholder="filter peer or folder..."
                value={respFilter}
                onInput={(e) => setRespFilter((e.target as HTMLInputElement).value)}
              />
              <button
                class={`btn toggle ${flacOnly ? "on" : ""}`}
                onClick={() => setFlacOnly((v) => !v)}
              >
                FLAC only
              </button>
              <button
                class={`btn toggle ${freeSlotsOnly ? "on" : ""}`}
                onClick={() => setFreeSlotsOnly((v) => !v)}
              >
                free slots
              </button>
              <select
                class="select"
                value={sortBy}
                onChange={(e) => setSortBy((e.target as HTMLSelectElement).value as SortBy)}
              >
                <option value="speed">sort: speed</option>
                <option value="files">sort: tracks</option>
                <option value="queue">sort: queue</option>
              </select>
              <span class="num">{groupedFolders.length} folders</span>
            </div>

            {!selectedSearchId ? (
              <div class="empty">start a search on the left to browse and download</div>
            ) : groupedFolders.length === 0 ? (
              <div class="empty">no matching folders</div>
            ) : (
              <>
                <div class="folder-list">
                  {paginate(groupedFolders, searchPage, 25).map((g) => {
                    const open = !!expandedFolders[g.key];
                    return (
                      <div key={g.key}>
                        <div
                          class={`folder-row ${open ? "open" : ""}`}
                          onClick={() => toggleFolder(g.key)}
                        >
                          <span class="chev">{open ? "▾" : "▸"}</span>
                          <span class="peer-name" title={g.username}>
                            {g.username}
                          </span>
                          <span class="folder-path" title={g.directory}>
                            {g.directory || "(root)"}
                          </span>
                          <span class={`tag ${g.format.startsWith("FLAC") ? "accent" : ""}`}>
                            {g.format}
                          </span>
                          <span class="num">
                            {g.files.length} · {fmtBytes(g.totalBytes)}
                          </span>
                          <span class="num">{fmtSpeed(g.uploadSpeed)}</span>
                          <span class={`tag ${g.hasFreeSlot ? "ok" : "warn"}`}>
                            {g.hasFreeSlot ? "free" : `q:${g.queueLength}`}
                          </span>
                          <button
                            class="btn sm primary"
                            onClick={(e) => {
                              e.stopPropagation();
                              enqueueDownload(
                                g.username,
                                g.files.map((f) => ({ filename: f.filename, size: f.size })),
                              );
                            }}
                          >
                            download
                          </button>
                        </div>
                        {open && (
                          <div class="folder-tracks">
                            <table>
                              <tbody>
                                {g.files.map((f) => (
                                  <tr key={f.filename}>
                                    <td class="path">{baseOf(f.filename)}</td>
                                    <td class="num">{fmtSpecs(f)}</td>
                                    <td class="num">{fmtBytes(f.size)}</td>
                                    <td style={{ textAlign: "right", width: 70 }}>
                                      <button
                                        class="btn sm"
                                        onClick={() =>
                                          enqueueDownload(g.username, [
                                            { filename: f.filename, size: f.size },
                                          ])
                                        }
                                      >
                                        dl
                                      </button>
                                    </td>
                                  </tr>
                                ))}
                              </tbody>
                            </table>
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
                <Pager
                  page={searchPage}
                  total={groupedFolders.length}
                  perPage={25}
                  onChange={setSearchPage}
                />
              </>
            )}
          </section>
        </div>
      )}

      {tab === "downloads" && (
        <TransferTable
          rows={dls}
          page={dlPage}
          perPage={25}
          onPageChange={setDlPage}
          emptyText="no downloads tracked yet"
          onRemove={(u, id) => cancelTransfer("downloads", u, id)}
        />
      )}

      {tab === "uploads" && (
        <TransferTable
          rows={ups}
          page={ulPage}
          perPage={25}
          onPageChange={setUlPage}
          emptyText="no uploads active or queued"
          onRemove={(u, id) => cancelTransfer("uploads", u, id)}
        />
      )}

      {tab === "shares" && (
        <>
          <div class="row">
            <input
              class="input"
              placeholder="filter shared files..."
              value={shareQuery}
              onInput={(e) => {
                setShareQuery((e.target as HTMLInputElement).value);
                setSharePage(1);
              }}
            />
            <select
              class="select"
              value={sharePerPage}
              onChange={(e) => {
                setSharePerPage(Number((e.target as HTMLSelectElement).value));
                setSharePage(1);
              }}
            >
              <option value={25}>25 / page</option>
              <option value={50}>50 / page</option>
              <option value={100}>100 / page</option>
            </select>
            <button
              class="btn primary"
              onClick={() => triggerAction("/api/pawsoul/rescan", "full share rescan started")}
            >
              rescan now
            </button>
          </div>
          {shareData.files.length === 0 ? (
            <div class="empty">no matching shared files</div>
          ) : (
            <>
              <div class="table-wrap">
                <table>
                  <thead>
                    <tr>
                      <th>Virtual Path</th>
                      <th>Size</th>
                    </tr>
                  </thead>
                  <tbody>
                    {shareData.files.map((f) => (
                      <tr key={f.virtualPath}>
                        <td class="path">{f.virtualPath}</td>
                        <td class="num">{fmtBytes(f.size)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
              <Pager
                page={sharePage}
                total={shareData.total}
                perPage={sharePerPage}
                onChange={setSharePage}
              />
            </>
          )}
        </>
      )}
    </div>
  );
}

function paginate<T>(items: T[], page: number, perPage: number): T[] {
  const maxPage = Math.max(1, Math.ceil(items.length / perPage));
  const clamped = Math.min(Math.max(1, page), maxPage);
  const start = (clamped - 1) * perPage;
  return items.slice(start, start + perPage);
}

function Pager({
  page,
  total,
  perPage,
  onChange,
}: {
  page: number;
  total: number;
  perPage: number;
  onChange: (next: number) => void;
}) {
  if (total === 0) return null;
  const totalPages = Math.max(1, Math.ceil(total / perPage));
  const cur = Math.min(Math.max(1, page), totalPages);
  const start = (cur - 1) * perPage + 1;
  const end = Math.min(total, cur * perPage);
  return (
    <div class="pager">
      <span>
        showing {start.toLocaleString()}–{end.toLocaleString()} of {total.toLocaleString()}
      </span>
      <div class="pager-controls">
        <button class="btn sm" disabled={cur <= 1} onClick={() => onChange(1)}>
          first
        </button>
        <button class="btn sm" disabled={cur <= 1} onClick={() => onChange(cur - 1)}>
          prev
        </button>
        <span>
          page {cur} / {totalPages}
        </span>
        <button class="btn sm" disabled={cur >= totalPages} onClick={() => onChange(cur + 1)}>
          next
        </button>
        <button class="btn sm" disabled={cur >= totalPages} onClick={() => onChange(totalPages)}>
          last
        </button>
      </div>
    </div>
  );
}

function TransferTable({
  rows,
  page,
  perPage,
  onPageChange,
  emptyText,
  onRemove,
}: {
  rows: FileTransfer[];
  page: number;
  perPage: number;
  onPageChange: (next: number) => void;
  emptyText: string;
  onRemove: (username: string, id: string) => void;
}) {
  if (rows.length === 0) return <div class="empty">{emptyText}</div>;
  const visible = paginate(rows, page, perPage);
  return (
    <>
      <div class="table-wrap transfer-table-desktop">
        <table>
          <thead>
            <tr>
              <th>Peer</th>
              <th>File</th>
              <th>Progress</th>
              <th>Speed</th>
              <th>State</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {visible.map((r) => {
              const st = humanTransferState(r.state, r.queuePosition);
              return (
                <tr key={`${r.username}:${r.filename}:${r.id}`}>
                  <td>{r.username}</td>
                  <td class="path">{r.filename}</td>
                  <td class="num">
                    <span class="bar">
                      <span class="bar-fill" style={{ width: `${r.percentComplete.toFixed(1)}%` }} />
                    </span>
                    {r.percentComplete.toFixed(0)}% ({fmtBytes(r.bytesTransferred)} / {fmtBytes(r.size)})
                  </td>
                  <td class="num">{fmtSpeed(r.averageSpeed)}</td>
                  <td>
                    <span class={`tag ${st.cls}`}>{st.label}</span>
                  </td>
                  <td style={{ textAlign: "right" }}>
                    <button
                      class="btn sm danger"
                      onClick={() => onRemove(r.username, r.id)}
                    >
                      remove
                    </button>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      <div class="transfer-cards">
        {visible.map((r) => {
          const st = humanTransferState(r.state, r.queuePosition);
          return (
            <div class="transfer-card" key={`${r.username}:${r.filename}:${r.id}`}>
              <div class="transfer-card-title">{baseOf(r.filename)}</div>
              <div class="transfer-card-dir">{dirOf(r.filename)}</div>
              <div class="transfer-card-bar">
                <div class="bar-fill" style={{ width: `${r.percentComplete.toFixed(1)}%` }} />
              </div>
              <div class="transfer-card-meta">
                <span>
                  {r.percentComplete.toFixed(0)}% · {fmtBytes(r.bytesTransferred)} / {fmtBytes(r.size)}
                </span>
                <span>{fmtSpeed(r.averageSpeed)}</span>
              </div>
              <div class="transfer-card-foot">
                <span style={{ fontWeight: 600 }}>{r.username}</span>
                <span class={`tag ${st.cls}`}>{st.label}</span>
                <button
                  class="btn sm danger"
                  onClick={() => onRemove(r.username, r.id)}
                >
                  remove
                </button>
              </div>
            </div>
          );
        })}
      </div>
      <Pager page={page} total={rows.length} perPage={perPage} onChange={onPageChange} />
    </>
  );
}
