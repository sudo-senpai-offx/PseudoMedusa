/**
 * PseudoMedusa Service Worker v0.4.0
 *
 * Provides offline caching for the storefront shell and client-wasm tools
 * (Squoosh, Excalidraw, CyberChef, BentoPDF) so they load instantly on mobile
 * even without a network connection to the Garuda PC gateway.
 *
 * Strategy:
 *   - Cache-first for shell assets (HTML, CSS, JS, icons)
 *   - Network-first for API calls to the gateway (/run/*, /proxy/*, /manifests)
 *   - Fallback to cached offline page for navigation requests
 */

const CACHE_NAME = "pseudomedusa-v0.4.0";
const SHELL_ASSETS = [
  "/",
  "/index.html",
  "/manifest.webmanifest",
  "/icon-32.png",
  "/icon-128.png",
  "/icon-256.png",
  "/icon-512.png",
];

const CLIENT_WASM_ORIGINS = [
  "https://squoosh.app",
  "https://excalidraw.com",
  "https://cyberchef.io",
  "https://bento.pdf",
];

// Install: cache shell assets
self.addEventListener("install", (event) => {
  event.waitUntil(
    caches.open(CACHE_NAME).then((cache) => {
      return cache.addAll(SHELL_ASSETS);
    })
  );
  self.skipWaiting();
});

// Activate: clean up old caches
self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches.keys().then((keys) => {
      return Promise.all(
        keys.filter((key) => key !== CACHE_NAME).map((key) => caches.delete(key))
      );
    })
  );
  self.clients.claim();
});

// Fetch: route requests appropriately
self.addEventListener("fetch", (event) => {
  const url = new URL(event.request.url);

  // 1. Shell assets — cache first
  if (SHELL_ASSETS.includes(url.pathname)) {
    event.respondWith(
      caches.match(event.request).then((cached) => {
        return cached || fetch(event.request);
      })
    );
    return;
  }

  // 2. Client-WASM tools — network first, no caching (they load their own assets)
  if (CLIENT_WASM_ORIGINS.some((o) => url.hostname.endsWith(o.split("//")[1]))) {
    event.respondWith(fetch(event.request));
    return;
  }

  // 3. API calls to gateway (/run/*, /proxy/*, /manifests, /health, /metrics) — network first
  if (
    url.pathname.startsWith("/run/") ||
    url.pathname.startsWith("/proxy/") ||
    url.pathname === "/manifests" ||
    url.pathname === "/health" ||
    url.pathname === "/metrics"
  ) {
    event.respondWith(
      fetch(event.request).catch(() => {
        return new Response(
          JSON.stringify({
            error: "offline",
            message: "Gateway unreachable. Ensure your PC is running PseudoMedusa and reachable via Tailscale/LAN.",
          }),
          { status: 503, headers: { "Content-Type": "application/json" } }
        );
      })
    );
    return;
  }

  // 4. Navigation requests — serve the storefront shell (offline-capable)
  if (event.request.mode === "navigate") {
    event.respondWith(
      caches.match("/").then((cached) => {
        return cached || fetch(event.request);
      })
    );
    return;
  }

  // 5. Everything else — try network, fall back to cache
  event.respondWith(
    fetch(event.request).catch(() => caches.match(event.request))
  );
});
