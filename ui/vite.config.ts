import { defineConfig } from "vite";
import preact from "@preact/preset-vite";
import { viteSingleFile } from "vite-plugin-singlefile";

export default defineConfig({
  plugins: [preact(), viteSingleFile()],
  server: {
    proxy: {
      "/api": { target: "http://127.0.0.1:5030", ws: true },
      "/metrics": "http://127.0.0.1:5030",
    },
  },
});
