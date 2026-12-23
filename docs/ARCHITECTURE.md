# PseudoMedusa — Architecture

## Component diagram (text)

```
┌─────────────┐      ┌─────────────────────────────────────────┐
│  Client UI  │      │         PseudoMedusa Gateway (Rust)      │
│ (storefront │─────►│                                           │
│  or SDK)    │      │  axum Router                             │
└─────────────┘      │    ├─ POST /run/:capability              │
                     │    ├─ GET /health                        │
                     │    └─ GET /manifests                     │
                     │                                          │
                     │  Adapter Registry (providers/*.toml)     │
                     │  ┌───────────────────────────────────┐   │
                     │  │ capability → [provider mirrors]   │   │
                     │  └───────────────────────────────────┘   │
                     │                                          │
                     │  Router + Circuit Breaker                │
                     │  - latency-weighted round robin          │
                     │  - 10-min ban on 429/5xx                 │
                     │  - passive health tracking               │
                     │                                          │
                     │  Drivers                                 │
                     │  ├─ HTTP/REST  (reqwest, streamed)       │
                     │  ├─ CDP        (Lightpanda, Semaphore(3))│
                     │  ├─ WASM       (client-side, $0 server)  │
                     │  └─ CLI        (native Termux binaries)  │
                     │                                          │
                     └──────────────────────────────────────────┘
                         0.0.0.0:8080   RSS target <40 MB idle
```

## Request flow

1. Client calls `medusa.run("search.web", { q: "..." })` → `POST /run/search.web`.
2. Router looks up `search.web` in the registry, filters banned mirrors, picks the healthiest by latency.
3. Driver executes:
   - `http`: forward the request, stream `reqwest` bytes back to client.
   - `cdp`: acquire semaphore slot, open `ws://127.0.0.1:9222`, create incognito context, run the provider's DOM recipe, stream result, `close()` context, release semaphore.
   - `wasm`: return the manifest so the SDK loads the app in the user's browser (gateway does nothing but serve JSON).
   - `cli`: spawn the native binary with piped stdin/stdout (Termux local only).
4. Circuit breaker records success/failure + latency; mirror may be banned for 10 minutes.
5. Response streams back; no full payload ever held in RAM.

## CDP context lifecycle (3 GB guardrail)

```
Semaphore slot free? ──no──► wait (queue)
         │ yes
         ▼
Acquire slot ──► lightpanda serve (ws://127.0.0.1:9222)
         │
         ▼
New incognito context ──► run DOM recipe ──► stream result
         │
         └─► context.destroy() ──► release semaphore slot
```

Max 2–3 concurrent slots on SDM439; 50+ concurrent HTTP requests are fine.

## SDK contract (`@pseudomedusa/sdk`)

- Zero dependencies, ESM, fetch-only, <3 KB gzipped.
- `new Medusa(baseUrl, opts)` — `opts.incognitoOnly: true` filters out `trust_tier = "authenticated"` providers.
- `await medusa.run(capability, input, opts?)` → parsed JSON.
- `await medusa.stream(capability, input)` → `ReadableStream` for media/PDF.
- `await medusa.health()` → `{ ok, providers: [...] }`.
- `medusa.manifest(capability)` → returns client-first manifest for WASM/iframe apps.

## Directory layout

```
gateway/
  Cargo.toml
  src/main.rs       # axum entrypoint, :8080, tracing
  src/lib.rs        # Registry, Router, CircuitBreaker, drivers
  providers/*.toml  # declarative provider manifests
sdk/
  package.json      # @pseudomedusa/sdk, type: module
  src/index.ts      # Medusa class, fetch-only
web/
  index.html        # single-page storefront
scripts/*.sh        # Termux native CLI one-liners (ffmpeg, qpdf, vips, pandoc)
docs/               # RESEARCH.md, SPEC.md, ARCHITECTURE.md, PROVIDERS.md
```

## Where Lightpanda fits (and where it doesn't)

✅ Good for CDP: SearXNG HTML scraping when JSON is disabled, Cobalt form submission, public Stirling-PDF instances with no REST API, ephemeral inbox signup flows (Tier 1).
❌ Bad for CDP: Photopea, Excalidraw, Squoosh preview (canvas/pixel painting) → client WASM/iframe.
❌ Bad for CDP: large media transcoding → native Termux `ffmpeg`/`qpdf`/`vips`.
