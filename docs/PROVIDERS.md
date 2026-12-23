# PseudoMedusa — Orthogonal Provider Catalog

All providers below are **accountless**, **free**, and (where listed) **open source**. Status column reflects research from Dec 2026 — public volunteer instances rotate, which is exactly why the router uses mirror pools + circuit breakers.

## A. Search & web extraction

| Provider | Capability | Driver | Auth | Notes |
|----------|-----------|--------|------|-------|
| SearXNG public instances (searx.space) | `search.web` | http | none | 75+ instances; 260+ engines; feed: searx.space/data/instances.json; `?format=json` |
| Jina Reader (r.jina.ai) | `web2md` | http | none | 20 RPM anonymous; URL → Markdown; no paywall bypass |
| Lightpanda CDP (local) | any web-UI-only tool | cdp | none | Local ws://127.0.0.1:9222; 24–123 MB peaks (vendor-claimed) |

## B. Translation

| Provider | Capability | Driver | Auth | Notes |
|----------|-----------|--------|------|-------|
| LibreTranslate mirrors (cutie.dating, fedilab.app) | `translate.text` | http | none | Volunteer-run, unstable — pool + circuit breaker required |
| Argos Translate / self-hosted LibreTranslate | `translate.text` | cli | none | Offline fallback in Termux; never dies |

## C. Media (audio/video)

| Provider | Capability | Driver | Auth | Notes |
|----------|-----------|--------|------|-------|
| Cobalt (public instances / self-hosted) | `media.extract` | http | none | Accountless stream extraction; tracker-free |
| yt-dlp + ffmpeg | `media.extract` / remux | cli | none | Fully offline; ffmpeg ~40–80 MB RSS on SDM439 |

## D. Documents (PDF / office)

| Provider | Capability | Driver | Auth | Notes |
|----------|-----------|--------|------|-------|
| Stirling-Public instances | `pdf.*` | http | varies | Many public nodes need no login; merge/split/OCR/compress |
| Gotenberg (self-hosted) | `pdf.*` | http | none | DOCX/HTML/MD → PDF via multipart REST |
| qpdf + poppler | `pdf.*` | cli | none | PDF surgery, text/image extraction; near-zero RAM |
| pandoc | doc convert | cli | none | Markdown ↔ DOCX/EPUB/HTML/LaTeX, offline |
| PaperKnife+ (F-Droid) | `pdf.*` | native app | none | 21 offline PDF tools, no internet permission |

## E. Images

| Provider | Capability | Driver | Auth | Notes |
|----------|-----------|--------|------|-------|
| Squoosh (Chrome Labs) | image compress/convert | wasm | none | Client-side WASM; WebP/AVIF/MozJPEG/OxiPNG; $0 server RAM |
| libvips + ImageMagick | batch image | cli | none | Streaming architecture; tiny RAM on ARM |
| Imagepipe (F-Droid) | EXIF strip/resize | native app | none | Offline before sharing |

## F. Diagrams & whiteboards

| Provider | Capability | Driver | Auth | Notes |
|----------|-----------|--------|------|-------|
| Kroki | `diagram.render` | http | none | Mermaid/PlantUML/Graphviz/D2 → SVG/PNG |
| Excalidraw | diagrams | wasm/iframe | none | localStorage state; SVG/PNG export |
| Mermaid Live | diagrams | wasm/iframe | none | localStorage state; SVG/PNG export |

## G. Burner / ephemeral relays

| Provider | Capability | Driver | Auth | Notes |
|----------|-----------|--------|------|-------|
| 0x0.st | `burner.upload` | http | none | `curl -F'file=@...'`; size-based auto-expiry |
| PrivateBin | `burner.paste` | http | none | Zero-knowledge encrypted paste |
| PairDrop / Snapdrop | P2P transfer | wasm/iframe | none | Local Wi-Fi WebRTC; no cloud upload; no size limit |
| 1secmail / Guerrilla Mail | burner inbox | http/cdp | none | Ephemeral inbox for Tier 1 auto-burner flow |

## H. Maps & geocoding

| Provider | Capability | Driver | Auth | Notes |
|----------|-----------|--------|------|-------|
| Nominatim (OSM) | geocode/reverse | http | none | Light usage; identify your app via User-Agent |
| OSRM (OSM) | routing | http | none | Turn-by-turn |
| Overpass API | POI queries | http | none | Map data extraction |

## I. Code execution

| Provider | Capability | Driver | Auth | Notes |
|----------|-----------|--------|------|-------|
| Piston | code.run | http | none | Multi-language sandboxed execution |

## Native SDM439 fallbacks (Termux, F-Droid)

`pkg install ffmpeg imagemagick libvips qpoppler pandoc qpdf tesseract` — all run offline, under ~150 MB RSS, and bypass the Android LMK that kills browser WASM tabs on large files. These are the Tier 0/1 local fallbacks when every public mirror is down.

## Manifest files

Live TOML manifests: `gateway/providers/*.toml` (starter pack included: searxng, jina-reader, cobalt, stirling-pdf, kroki, 0x0.st). Add a new provider by dropping one TOML file — no Rust recompile required for registry changes (the gateway reloads manifests on startup; hot-reload is post-MVP).
