<p align="center">
  <img src="assets/logo.svg" width="96" height="96" alt="pawsoul logo" />
</p>

<h1 align="center">pawsoul</h1>

<p align="center">
  Headless Rust Soulseek daemon with real-time inotify share indexing, zero-copy Linux uploads, Prometheus + Discord alerts, and slskd-v0 API compatibility.
</p>

## Why

`pawsoul` is a small, self-contained Rust replacement for `slskd` designed for headless Linux music boxes:

- **No .NET runtime**: single static-ish Rust binary with an embedded Preact/Vite/TypeScript UI.
- **Real-time share indexing**: watches `/media/music` (or any configured roots) via `notify`/inotify with debounced incremental updates and a SQLite `(mtime, size)` audio-metadata cache, so shares stay in sync with disk without full rescans.
- **Zero-copy uploads on Linux**: built on [`rv32ima/soulseek-rs`](https://github.com/rv32ima/soulseek-rs) (`pawsoul` branch, forked from [`michel/soulseek-rs`](https://github.com/michel/soulseek-rs)) using `sendfile(2)` in 2 MiB chunks and 256 KiB transfer buffers.
- **slskd-v0 API drop-in**: implements the `/api/v0/*` endpoints (`application`, `searches`, `transfers/downloads`, `transfers/uploads`, `shares`), `X-API-Key` auth, `<downloads>/<leaf_dir>/` layout, and `SLSKD_*` environment variable fallbacks so [`cratehound`](https://github.com/rv32ima/cratehound) drops straight in.
- **First-class observability**: Prometheus `/metrics` endpoint plus cooldown-gated Discord webhook alerts on `Relogged` kicks, unexpected disconnects, login rejections, and suspected silent search temp-bans.
- **Responsive web UI**: single-file Preact + TypeScript UI over `/api/ws` with a 2-pane search workbench, manual folder/track downloads, paginated views across every tab, and mobile transfer cards.

## Quick start

Copy [`pawsoul.example.toml`](pawsoul.example.toml) and run:

```bash
pawsoul --config /etc/pawsoul/pawsoul.toml
```

Credentials can be provided in TOML (`username_file`, `password_file`, `api_key_file`) or via environment variables (`PAWSOUL_USERNAME`, `PAWSOUL_PASSWORD`, `PAWSOUL_API_KEY`, or slskd's `SLSKD_SLSK_USERNAME`, `SLSKD_SLSK_PASSWORD`, `SLSKD_API_KEY`).

## NixOS module

Add `pawsoul` to your flake inputs and enable `services.pawsoul`:

```nix
{
  inputs.pawsoul.url = "github:rv32ima/pawsoul";
}
```

```nix
{ inputs, ... }:
{
  imports = [ inputs.pawsoul.nixosModules.pawsoul ];

  services.pawsoul = {
    enable = true;
    openFirewall = true;
    environmentFile = "/run/secrets/soulseek-env";
    settings = {
      server.listen = "127.0.0.1:5030";
      soulseek = {
        listen_port = 50300;
        upload_slots = 64;
        description = "headless pawsoul node";
      };
      shares.directories = [ "/media/music" ];
      directories = {
        downloads = "/media/downloads/slskd/complete";
        incomplete = "/media/downloads/slskd/incomplete";
      };
    };
  };
}
```

## Development

```bash
nix flake check
nix develop
```

## Credits

Built on [`michel/soulseek-rs`](https://github.com/michel/soulseek-rs) (`soulseek-rs-lib`), MIT licensed.
