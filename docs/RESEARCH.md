# Research & Evidence Base — PseudoMedusa

All claims in this spec are tied to sources fetched during planning (Dec 2026). Numbers flagged **"vendor-claimed"** come from the project's own marketing/benchmarks and must be re-measured in CI before release.

---

## 1. Target device: Snapdragon 439 + 3 GB RAM

| Fact | Source |
|------|--------|
| CPU: 8× Cortex-A53 (4× 2.0 GHz + 4× 1.45 GHz), 12 nm, ARMv8-A | Qualcomm SDM439 product brief; nanoreview.net |
| GPU: Adreno 505, 650 MHz, ~62 GFLOPS, OpenGL ES 3.2 / Vulkan 1.0 / OpenCL 2.0 | Qualcomm / nanoreview |
| Memory: LPDDR3, 800 MHz, 32-bit bus, 6.4 GB/s, max 5 GB | nanoreview / Qualcomm brief |
| Sustained power limit: ~5 W | nanoreview |
| Android low-memory killer daemon (`lmkd`) kills least-essential processes under memory pressure; PSI-based monitoring default on Android 10+ | source.android.com/docs/core/perf/lmkd |
| Android (Go edition) targets entry-level/low-RAM devices; min RAM 1 GB (Android 10–12), 2 GB (Android 13) | developer.android.com/guide/topics/androidgo |
| Qualcomm device LMK defaults can kill near ~90 MB headroom on some configs; zRAM often 1 GB on 3 GB devices | Qualcomm `init.rc` analysis (crok gist) |

**Implication:** In-browser WASM transcoding (ffmpeg.wasm, in-browser AI models) will be LMK-killed on files over ~50 MB on a 3 GB SDM439 device. Native Termux CLI binaries (ffmpeg, qpdf, vips, pandoc) run at ~40–150 MB RSS and survive — hence PseudoMedusa's **native-first** rule for heavy media/PDF.

---

## 2. Lightpanda (headless browser) — vendor claims, verify in CI

- Built from scratch in **Zig**, embeds V8, skips CSS layout, pixel painting, WebGL, and `<canvas>` rendering.
- **Vendor-claimed:** 16× lighter and 9× faster than Chromium; peaks 24–123 MB RAM vs Chromium's multi-GB footprint (lightpanda-io/lightpanda).
- Exposes a standard **Chrome DevTools Protocol** endpoint at `ws://127.0.0.1:9222`; each CDP connection = isolated ephemeral browser context; memory freed immediately on disconnect.
- **Caveat:** cannot drive canvas-heavy editors (Photopea, Excalidraw render) or take real screenshots. Those route to client-side iframes/WASM only.

> ⚠️ Benchmark figures above are vendor-claimed. Add a CI gate (fetch 933 real pages, measure RSS) before using the "9× faster / 16× lighter" numbers in any public claim.

---

## 3. SearXNG — metasearch, accountless, key-free

- searx.space lists **75+ online instances**; aggregates **260+ search services**; users neither tracked nor profiled.
- Live machine-readable feed: `https://searx.space/data/instances.json` (per-instance timing, TLS/HTTP/HTML grades, uptime, working engines).
- API: `GET /search?q=...&format=json` → JSON results; JSON must be enabled by the instance admin (many public instances enable it).
- Instances go up/down daily → PseudoMedusa must treat SearXNG as a **mirror pool with health-based failover**, never a single hardcoded endpoint.

Sources: searx.space; docs.searxng.org (Search API); SSD Nodes guide on consuming instances.json.

---

## 4. Web → Markdown — Jina Reader

- `https://r.jina.ai/<url>` converts any public URL to LLM-friendly Markdown, **no account, no API key**.
- Anonymous limit: **20 RPM per IP** (vendor-documented); optional free key raises to 500 RPM.
- `X-Engine: direct | browser | cf-browser-rendering`; does **not** actively bypass bot protections or paywalls.

Source: jina.ai/reader.

---

## 5. Translation — the fragile piece (design consequence)

- LibreTranslate's main public instance (libretranslate.com) now **requires an API key**; community mirrors (translate.argosopentech.com, terraprint.co, lt.vern.cc) have returned 403/502 or stopped resolving (LibreTranslate issue #466; Pipeworx verification 2026-08).
- Remaining no-key mirrors (translate.cutie.dating, translate.fedilab.app) are volunteer-run and unstable by design.
- **Design consequence:** translation is **Tier 1** in PseudoMedusa: a mirror pool with circuit breaker + **offline fallback** — Argos Translate / self-hosted LibreTranslate running natively in Termux — so the capability never dies when public mirrors do.

Sources: docs.libretranslate.com/community/mirrors; github.com/LibreTranslate/LibreTranslate#466; free-api.dev/api/libretranslate.

---

## 6. Media extraction — Cobalt + yt-dlp

- Cobalt (cobalt.tools): **accountless**, tracker-free audio/video stream extraction from major platforms; public instances + self-hostable API.
- Native fallback: `yt-dlp` + `ffmpeg` in Termux — fully offline, zero server cost, ~40–80 MB RSS for ffmpeg remux/transcode.

---

## 7. Documents — Stirling-PDF, Gotenberg, qpdf/poppler/pandoc

- Stirling-PDF: full server-grade PDF manipulation (merge, split, rotate, OCR, compress, grayscale, repair); public instances exist without login; self-hostable.
- Gotenberg: Docker/binary microservice converting DOCX/HTML/Markdown → PDF via multipart REST.
- Native (Termux): `qpdf` (PDF surgery), `poppler` (pdftotext/pdfimages), `pandoc` (universal document converter) — all tiny RSS.

---

## 8. Images — Squoosh (client WASM) + libvips/ImageMagick (native)

- Squoosh (Google Chrome Labs): client-side WebP/AVIF/MozJPEG/OxiPNG compression via WASM, **zero uploads**, real-time split-screen preview.
- libvips: **streaming** image architecture — resizes/converts massive images with tiny RAM; ideal for SDM439 batch jobs.
- Imagepipe (F-Droid): offline EXIF strip/resize/compress before sharing.

---

## 9. Diagrams — Kroki (key-free) + Excalidraw / Mermaid Live (client)

- Kroki: text (Mermaid, PlantUML, Graphviz, D2) → SVG/PNG via URL or POST, **no account**.
- Excalidraw & Mermaid Live Editor: state in browser localStorage; export SVG/PNG; zero accounts.

---

## 10. Burner / ephemeral relays — 0x0.st, PrivateBin, PairDrop, 1secmail

- 0x0.st: `curl -F'file=@...' https://0x0.st` → instant ephemeral URL, no login, size-based auto-expiry.
- PrivateBin: zero-knowledge encrypted paste (URL fragment holds the key; server never sees plaintext).
- PairDrop / Snapdrop: local Wi-Fi WebRTC P2P transfer, **no cloud upload**, no file size limit, no account.
- 1secmail / Guerrilla Mail: ephemeral inboxes for the Tier 1 auto-burner flow.

---

## 11. Maps & geocoding — OpenStreetMap ecosystem (accountless, light usage)

- **Nominatim**: geocoding / reverse geocoding.
- **OSRM**: turn-by-turn routing.
- **Overpass API**: POI / map-data queries.
- Respect the OSM tile usage policy; add an email/User-Agent for heavier use.

---

## 12. Code execution — Piston

- Piston: accountless multi-language code execution API (Rust backend project) for sandboxed snippets.

---

## Stack-fit summary (3 GB RAM constraint)

| Layer | Choice | Why |
|-------|--------|-----|
| Gateway | Rust + Axum + Tokio | Native speed; RSS ~10–30 MB idle; semaphore-bounded concurrency |
| Browser automation | Lightpanda CDP | 24–123 MB peaks vs Chromium multi-GB; ephemeral contexts die after use |
| Heavy media / PDF | Native Termux CLI (ffmpeg/qpdf/vips/pandoc) | Bypasses browser LMK entirely; <150 MB RSS |
| Visual/canvas editors | Client-side WASM / iframe | Zero server RAM; user's device pays the cost |
| SDK | Zero-dep ESM, <3 KB gzipped | Downstream apps import one fetch wrapper, nothing else |
