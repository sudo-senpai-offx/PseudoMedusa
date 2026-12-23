// @pseudomedusa/sdk — zero-dependency, fetch-only client (<2 KB gzipped target)
// Usage:
//   import Medusa from "@pseudomedusa/sdk";
//   const medusa = new Medusa("http://localhost:8080");
//   const res = await medusa.run("translate.text", { text: "Hello", to: "es" });

export type MedusaInput = Record<string, unknown>;

export interface RunOptions {
  /** Only route to incognito/accountless providers (default: true) */
  incognitoOnly?: boolean;
  /** Per-request timeout in milliseconds */
  timeoutMs?: number;
  /** Preferred mirror URL hint (passed as X-Medusa-Mirror header) */
  preferredMirror?: string;
}

export interface MedusaOptions {
  baseUrl: string;
  incognitoOnly?: boolean;
  headers?: Record<string, string>;
}

class Medusa {
  private baseUrl: string;
  private incognitoOnly: boolean;
  private headers: Record<string, string>;

  constructor(opts: MedusaOptions | string) {
    if (typeof opts === "string") {
      this.baseUrl = opts.replace(/\/$/, "");
      this.incognitoOnly = true;
      this.headers = {};
    } else {
      this.baseUrl = opts.baseUrl.replace(/\/$/, "");
      this.incognitoOnly = opts.incognitoOnly ?? true;
      this.headers = opts.headers ?? {};
    }
  }

  private async request(
    path: string,
    init: RequestInit = {}
  ): Promise<unknown> {
    const url = `${this.baseUrl}${path}`;
    const headers: Record<string, string> = {
      "Content-Type": "application/json",
      ...this.headers,
      ...(init.headers as Record<string, string>),
    };
    const res = await fetch(url, { ...init, headers });
    if (!res.ok) {
      const body = await res.text().catch(() => "");
      throw new Error(`PseudoMedusa ${res.status}: ${body}`);
    }
    const ct = res.headers.get("content-type") ?? "";
    return ct.includes("application/json") ? res.json() : res.text();
  }

  /**
   * Run a capability: POST /run/{capability}
   * Standardized input/output per capability (see docs/SPEC.md).
   */
  async run<T = unknown>(
    capability: string,
    input: MedusaInput = {},
    opts: RunOptions = {}
  ): Promise<T> {
    const headers: Record<string, string> = {
      ...this.headers,
      "X-Medusa-Incognito": opts.incognitoOnly === false ? "0" : "1",
    };
    if (opts.preferredMirror) {
      headers["X-Medusa-Mirror"] = opts.preferredMirror;
    }

    const init: RequestInit = {
      method: "POST",
      headers,
      body: JSON.stringify(input),
    };
    if (opts.timeoutMs) {
      init.signal = AbortSignal.timeout(opts.timeoutMs);
    }

    const res = await fetch(`${this.baseUrl}/run/${encodeURIComponent(capability)}`, init);
    if (!res.ok) {
      const body = await res.text().catch(() => "");
      throw new Error(`Capability ${capability} failed (${res.status}): ${body}`);
    }
    const ct = res.headers.get("content-type") ?? "";
    return (ct.includes("application/json") ? await res.json() : await res.text()) as Promise<T>;
  }

  /**
   * Stream a capability response back as a Response (media/PDF).
   * Body is never buffered by the gateway — piped straight through.
   */
  async stream(capability: string, body: BodyInit): Promise<Response> {
    const res = await fetch(`${this.baseUrl}/run/${encodeURIComponent(capability)}`, {
      method: "POST",
      headers: { ...this.headers },
      body,
    });
    if (!res.ok) {
      throw new Error(`Stream ${capability} failed (${res.status})`);
    }
    return res;
  }

  /** Gateway health + provider snapshot with circuit-breaker health. */
  async health(): Promise<unknown> {
    return this.request("/health", { method: "GET" });
  }

  /** List registered providers and their live health (healthy / cooldown / client-wasm). */
  async manifests(): Promise<unknown> {
    return this.request("/manifests", { method: "GET" });
  }

  /**
   * Return manifests for a capability so a client-first (WASM/iframe) app
   * can be loaded in the user's browser — $0 server RAM.
   */
  async manifest(capability: string): Promise<unknown> {
    const mans = await this.manifests();
    const list = Array.isArray(mans)
      ? mans
      : (mans as any)?.providers ?? [];
    return list.find((m: any) => m.capability === capability) ?? null;
  }

  /**
   * Probe a specific provider by id using its built-in probe_payload.
   * Returns { pass, latency_ms, status, byte_length, output, ... }.
   */
  async probe(providerId: string): Promise<unknown> {
    const res = await fetch(`${this.baseUrl}/probe/${encodeURIComponent(providerId)}`, {
      method: "POST",
      headers: { ...this.headers },
    });
    if (!res.ok) {
      const body = await res.text().catch(() => "");
      throw new Error(`Probe ${providerId} failed (${res.status}): ${body}`);
    }
    return res.json();
  }

  /**
   * Execute a multi-step pipeline chain.
   * Steps: [{ capability: string, input: Record<string, unknown> }]
   * Outputs chain via {{step.N.output}} placeholders.
   * Returns { steps: number, output: unknown }.
   */
  async pipeline<T = unknown>(
    steps: Array<{ capability: string; input: Record<string, unknown> }>
  ): Promise<T> {
    const res = await fetch(`${this.baseUrl}/pipeline`, {
      method: "POST",
      headers: { ...this.headers, "Content-Type": "application/json" },
      body: JSON.stringify(steps),
    });
    if (!res.ok) {
      const body = await res.text().catch(() => "");
      throw new Error(`Pipeline failed (${res.status}): ${body}`);
    }
    return res.json() as Promise<T>;
  }
}

export default Medusa;
