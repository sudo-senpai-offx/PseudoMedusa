# PseudoMedusa

One head. Many stateless snakes. Zero subscriptions.

PseudoMedusa is a lean, accountless web-tools aggregator and unified router: a **Rust + Axum micro-kernel** that fronts dozens of free, open, accountless services (search, web→markdown, translation, media extraction, PDF, images, diagrams, burner relays, maps) through a **single entrypoint**, with a **<3 KB gzipped, zero-dependency TypeScript/ESM SDK** (`@pseudomedusa/sdk`) so your other web apps stay featherlight.

Designed from day one for a **3 GB RAM / Snapdragon 439 host** (Termux + native CLI + Lightpanda CDP): browser tabs running ffmpeg.wasm get Android-LMK-killed on files over ~50 MB, while native binaries stay under ~150 MB RSS.

## Architecture in one line

```
client → SDK → Rust gateway (Axum) → provider pool
                              ├─ HTTP/REST (SearXNG, Kroki, Jina Reader…)
                              ├─ Lightpanda CDP (UI-only web apps, incognito)
                              └─ client WASM/iframe (Squoosh, Excalidraw — $0 server RAM)
                              → result streamed back → context destroyed
```

## Tiers of trust

| Tier | What | Default? | State |
|------|------|----------|-------|
| **Tier 0 — Incognito** | Fresh HTTP client or Lightpanda context per request; stripped headers; randomized UA; no cookies | ✅ Yes | Destroyed after every request |
| **Tier 1 — Ephemeral burner** | Auto-provision disposable sessions (temp mail + CDP), in-memory JWT, discarded on 429/403 | Opt-in | Short-lived, self-healing |
| **Tier 2 — BYO vault** | Encrypted local vault for user-supplied cookies/tokens (opt-in plugin only, never in core) | Opt-in | `vault.enc`, AES-256-GCM |

## Quick start

```bash
# 1. Gateway (Rust) — binds :8080
cd gateway && cargo run --release

# 2. SDK from any downstream web app
# npm install @pseudomedusa/sdk  (or vendor the local sdk/ folder)
import Medusa from "@pseudomedusa/sdk";
const medusa = new Medusa("http://localhost:8080");
const res = await medusa.run("translate.text", { text: "Hello", to: "es" });

# 3. Native SDM439 helpers (Termux)
chmod +x scripts/*.sh
./scripts/compress-video.sh input.mp4 output.mp4      # ffmpeg, software, ~40-80 MB RAM
./scripts/extract-audio.sh video.mp4 audio.mp3
./scripts/merge-pdf.sh a.pdf b.pdf out.pdf            # qpdf
./scripts/compress-image.sh photo.jpg photo.webp      # imagemagick
```

## Research backbone

Every architectural claim is sourced in `docs/RESEARCH.md`: SDM439 LMK behavior (AOSP docs), SearXNG public-instance feed (searx.space), LibreTranslate mirror instability, Jina Reader anonymous limits, Lightpanda vendor RAM claims (flagged vendor-claimed — verify in CI).

## Roadmap

| Milestone | Content |
|-----------|---------|
| M1 | Research + spec + architecture + provider catalog (this repo state) |
| M2 | Gateway skeleton: TOML registry, HTTP driver, circuit breaker, CDP semaphore |
| M3 | Lightpanda CDP driver for UI-only web apps |
| M4 | `@pseudomedusa/sdk` v0.1 + single-page storefront |
| M5 | Termux native scripts + Android share-sheet / Termux:Widget integration |
| M6 | Public GitHub launch: **PseudoMedusa** |

License: MIT (intended).
