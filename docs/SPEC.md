# PseudoMedusa — System Specification

**Version:** 0.1 (MVP foundation)  
**Status:** Spec → scaffolding next

---

## 1. Vision & name

**"PseudoMedusa"**: one head (the gateway) dispatching many independent, stateless "snakes" (provider adapters). Each snake lives for exactly one request, then dies — no sessions, no sticky state, no accounts in the core. Public GitHub repo intent: aggregate every accountless/free/open tool behind a single entrypoint, expose an API to the author's other web apps via a publishable SDK (`@pseudomedusa/sdk`), and keep everything lean enough to self-host on a Snapdragon 439 / 3 GB RAM device via Termux.

---

## 2. Goals (MVP)

| ID | Goal |
|----|------|
| G1 | Single HTTP entrypoint: `POST /run/{capability}` + `GET /health` + `GET /manifests` |
| G2 | Three execution drivers: **HTTP/REST**, **Lightpanda CDP** (ephemeral incognito), **client passthrough** (WASM/iframe — $0 server RAM) |
| G3 | Declarative provider registry in TOML — **zero** hardcoded providers in the binary |
| G4 | Resilient routing: per-capability mirror pools, latency-weighted round robin, circuit breaker on 429/5xx/timeout |
| G5 | 3 GB RAM-safe: `tokio::sync::Semaphore` cap of 2–3 concurrent CDP contexts; streaming proxy, never buffer full payloads |
| G6 | Tier 0 = pure accountless/incognito by default; Tier 1 = ephemeral auto-burner sessions; Tier 2 = opt-in BYO encrypted vault |
| G7 | `<3 KB` gzipped, zero-dependency TypeScript/ESM SDK for downstream apps |
| G8 | Offline-capable core: Rust-native micro-tools (image/ravif, lopdf, pulldown-cmark, scraper) compile into the gateway binary |

---

## 3. Non-goals (explicit, to prevent scope creep)

- Canvas/PDF visual editing via CDP (Lightpanda cannot paint `<canvas>`) → client iframe/WASM only
- Persistent end-user accounts in the gateway core
- Server-side transcoding of >50 MB media on the gateway host → client WASM or native Termux CLI
- API keys required for Tier 0 (only Tier 2 opt-in, or where a provider mandates a paid tier — then it's flagged `trust_tier = "authenticated"` and filtered out by default)

---

## 4. Capability contract (standardized I/O)

Every capability has a fixed JSON schema regardless of which provider backs it. Downstream apps never break when a provider dies and another takes over.

| Capability | Input (JSON) | Output |
|---|---|---|
| `search.web` | `{ q: string, page?: number }` | `{ results: [{title, url, snippet, engine?}] }` |
| `web2md` | `{ url: string }` | `{ markdown: string, title?: string }` |
| `translate.text` | `{ text: string, from?: string, to: string }` | `{ translatedText: string, detected?: string }` |
| `media.extract` | `{ url: string }` | `{ audio_url?, video_url?, duration?, format? }` |
| `pdf.merge` | multipart file(s) | `application/pdf` (streamed) |
| `pdf.compress` / `split` / `ocr` | multipart file + options | `application/pdf` or text (streamed) |
| `diagram.render` | `{ code, type: "mermaid\|graphviz\|plantuml\|d2", format?: "svg\|png" }` | image bytes + content-type |
| `burner.upload` | multipart file | `{ url: string, expires_in?: number }` |
| `burner.paste` | `{ content: string, ttl?: number }` | `{ url: string }` |

SDK usage: `await medusa.run("translate.text", { text: "Hello", to: "es" })`.

---

## 5. Provider manifest schema (TOML)

One file per provider in `gateway/providers/<name>.toml`. Example:

```toml
id = "search.searxng-01"
capability = "search.web"
driver = "http"
trust_tier = "incognito"

base_urls = [
  "https://searx.beastie.example.com/",
  "https://searx2.example.com/",
]

endpoints = { search = "/search?q={q}&format=json" }

headers = { "Accept" = "application/json", "User-Agent" = "PseudoMedusa/0.1" }
timeout_ms = 20000
ram_mb_estimate = 2
client_first = false
```

| Field | Meaning |
|-------|---------|
| `id` | Unique provider id |
| `capability` | Capability it serves (matches `/run/{capability}`) |
| `driver` | `http` | `cdp` | `wasm` | `cli` |
| `trust_tier` | `incognito` (default) \| `burner` \| `authenticated` |
| `base_urls` | Mirror pool; router rotates among healthy ones |
| `endpoints` | Capability → path template on that base |
| `headers` | Extra upstream headers |
| `timeout_ms` | Per-request timeout |
| `ram_mb_estimate` | Planner hint for the semaphore/scheduler |
| `client_first` | `true` = serve manifest to the user's browser; gateway costs $0 |

Driver semantics:

- **`http`** — direct `reqwest` proxy with byte-streaming; no server-side buffering.
- **`cdp`** — acquire Lightpanda incognito context from semaphore, run a tiny JS DOM recipe, stream output back, destroy context on disconnect.
- **`wasm`** — gateway serves the manifest; the SDK loads the client-side WASM app in the user's browser.
- **`cli`** — spawn a native Termux binary (ffmpeg, qpdf, vips, pandoc); local execution only, bypasses browser LMK.

---

## 6. Routing & resilience

1. Lookup capability → candidate providers from registry.
2. Filter out circuit-banned providers.
3. Select via **latency-weighted round-robin** among healthy mirrors.
4. On `429` / `5xx` / timeout: increment failure count; **ban mirror for 10 minutes**; retry next mirror.
5. Health is **passive** (recorded on live requests) — no background health-check spam that would itself rate-limit public instances.
6. CDP contexts: acquired from `Semaphore::new(3)` on 3 GB hosts; context closed immediately after the response streams out.

---

## 7. Memory guardrails (SDM439 / 3 GB RAM)

| Guardrail | Value |
|-----------|-------|
| Max concurrent CDP contexts | 2–3 (`PSEUDOMEDUSA_MAX_CDP`, default 3) |
| HTTP concurrency | high (lightweight) |
| Streaming | `reqwest` byte stream → client; never buffer full video/PDF payloads |
| Gateway RSS target | <40 MB idle, <120 MB under load |
| Per-request timeout | 30 s (HTTP), 120 s (CDP) |
| Temp file dir | `/tmp/pseudomedusa` only; no writes to `/sdcard` from gateway |

---

## 8. Security model

- **Incognito by default:** stripped cookies, randomized User-Agent rotation, no persisted session state between requests.
- No secrets committed to git; admin actions gated by `PSEUDOMEDUSA_ADMIN_TOKEN` env var.
- CDP sandbox: no `file://` navigation, downloads confined to `/tmp/pseudomedusa`.
- Tier 2 vault (`vault.enc`) is opt-in only, AES-256-GCM, mounted only when explicitly enabled; never part of the core binary.
- CORS restricted to configured origins.

---

## 9. Deliverables (MVP)

- `gateway/` — Rust Axum micro-kernel + provider TOML registry
- `sdk/` — `@pseudomedusa/sdk` (zero-dep ESM)
- `scripts/` — Termux share-sheet / native CLI one-liners for SDM439
- `web/` — single-page storefront
- `docs/` — research, spec, architecture, provider catalog

---

## 10. Milestones

| Milestone | Content |
|-----------|---------|
| M1 | Research + spec + architecture + provider catalog |
| M2 | Gateway skeleton: registry, HTTP driver, circuit breaker, CDP semaphore |
| M3 | Lightpanda CDP driver for UI-only web apps |
| M4 | SDK v0.1 + storefront shell |
| M5 | Termux native scripts + Android share-sheet / Termux:Widget integration |
| M6 | Public GitHub launch: **PseudoMedusa** |
