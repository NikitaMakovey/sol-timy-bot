import { env } from "../env.js";
import type { AssetInfo } from "./assets.js";

/**
 * Thin HTTP client for timy-indexer (docs/ARCHITECTURE-rust.md §2 "HTTP API").
 *
 * Every call has a hard timeout; callers treat any thrown error as "indexer
 * unavailable" and fall back to RPC/DAS, so the indexer is an accelerator,
 * never a single point of failure.
 */

/** `AssetDto` — superset of the server's `AssetInfo`. */
export interface IndexerAssetDto {
  id: string;
  name: string;
  image: string | null;
  owner: string;
  collection: string | null;
  standard: "core";
  compressed: boolean;
  programmable: boolean;
  slot: number;
}

export class IndexerError extends Error {
  constructor(
    message: string,
    public readonly status: number | null,
  ) {
    super(message);
    this.name = "IndexerError";
  }
}

export interface IndexerClientOptions {
  baseUrl: string;
  apiToken?: string | null;
  timeoutMs?: number;
  /** Injectable for tests. */
  fetchImpl?: typeof fetch;
}

export class IndexerClient {
  private readonly baseUrl: string;
  private readonly apiToken: string | null;
  private readonly timeoutMs: number;
  private readonly fetchImpl: typeof fetch;

  constructor(opts: IndexerClientOptions) {
    this.baseUrl = opts.baseUrl.replace(/\/+$/, "");
    this.apiToken = opts.apiToken ?? null;
    this.timeoutMs = opts.timeoutMs ?? 2500;
    this.fetchImpl = opts.fetchImpl ?? fetch;
  }

  private async request<T>(
    method: "GET" | "POST",
    route: string,
    body?: unknown,
  ): Promise<{ status: number; json: T | null }> {
    let res: Response;
    try {
      res = await this.fetchImpl(this.baseUrl + route, {
        method,
        headers: {
          accept: "application/json",
          ...(body !== undefined ? { "content-type": "application/json" } : {}),
          ...(this.apiToken ? { authorization: `Bearer ${this.apiToken}` } : {}),
        },
        body: body === undefined ? undefined : JSON.stringify(body),
        signal: AbortSignal.timeout(this.timeoutMs),
      });
    } catch (e) {
      const reason = e instanceof Error ? `${e.name}: ${e.message}` : String(e);
      throw new IndexerError(`indexer ${method} ${route} failed: ${reason}`, null);
    }
    if (res.status === 404) return { status: 404, json: null };
    if (!res.ok) {
      throw new IndexerError(`indexer ${method} ${route} → HTTP ${res.status}`, res.status);
    }
    const text = await res.text();
    try {
      return { status: res.status, json: text ? (JSON.parse(text) as T) : null };
    } catch {
      throw new IndexerError(`indexer ${method} ${route} returned invalid JSON`, res.status);
    }
  }

  async health(): Promise<{ ok: boolean; lastSlot: number; lagSlots: number }> {
    const { json } = await this.request<{ ok: boolean; lastSlot: number; lagSlots: number }>(
      "GET",
      "/health",
    );
    if (!json) throw new IndexerError("indexer /health returned no body", 404);
    return json;
  }

  /** `null` = the indexer has no row for this asset (not necessarily non-existent on chain). */
  async getAsset(id: string): Promise<IndexerAssetDto | null> {
    const { json } = await this.request<IndexerAssetDto>("GET", `/v1/assets/${encodeURIComponent(id)}`);
    return json;
  }

  async listOwnerAssets(owner: string, collection?: string): Promise<IndexerAssetDto[]> {
    const q = collection ? `?collection=${encodeURIComponent(collection)}` : "";
    const { status, json } = await this.request<{ items: IndexerAssetDto[] }>(
      "GET",
      `/v1/owners/${encodeURIComponent(owner)}/assets${q}`,
    );
    if (status === 404) throw new IndexerError(`indexer does not know owner ${owner}`, 404);
    if (!json || !Array.isArray(json.items)) {
      throw new IndexerError("indexer owner listing is malformed", status);
    }
    return json.items;
  }

  /**
   * `GET /v1/collections/:c` — the indexer's ownership data for `c` is
   * authoritative only when `watched && snapshotSlot !== null`.
   */
  async collectionStatus(collection: string): Promise<{ watched: boolean; snapshotSlot: number | null }> {
    const { status, json } = await this.request<{ watched: boolean; snapshotSlot: number | null }>(
      "GET",
      `/v1/collections/${encodeURIComponent(collection)}`,
    );
    if (status === 404 || !json || typeof json.watched !== "boolean") {
      throw new IndexerError("indexer collection status is unavailable or malformed", status);
    }
    return { watched: json.watched, snapshotSlot: typeof json.snapshotSlot === "number" ? json.snapshotSlot : null };
  }

  async watch(params: { addresses?: string[]; collections?: string[] }): Promise<void> {
    const { status } = await this.request("POST", "/v1/watch", params);
    if (status === 404) throw new IndexerError("indexer /v1/watch not found", 404);
  }
}

export function toAssetInfo(dto: IndexerAssetDto): AssetInfo {
  return {
    id: dto.id,
    name: dto.name,
    image: dto.image ?? null,
    owner: dto.owner,
    collection: dto.collection ?? null,
    standard: dto.standard === "core" ? "core" : "tm",
    compressed: Boolean(dto.compressed),
    programmable: Boolean(dto.programmable),
  };
}

/** Process-wide client, or `null` when `INDEXER_URL` is unset. */
export const indexer: IndexerClient | null = env.indexerUrl
  ? new IndexerClient({
      baseUrl: env.indexerUrl,
      apiToken: env.indexerApiToken,
      timeoutMs: env.indexerTimeoutMs,
    })
  : null;

/**
 * Registers addresses with the indexer. Best effort: a failure is logged and
 * swallowed — the indexer also learns addresses from its own config, and the
 * client-driven `/confirm` path keeps working without it.
 */
export async function registerWatch(params: {
  addresses?: Array<string | null | undefined>;
  collections?: Array<string | null | undefined>;
}): Promise<boolean> {
  if (!indexer) return false;
  const addresses = [...new Set(params.addresses?.filter((a): a is string => Boolean(a)) ?? [])];
  const collections = [...new Set(params.collections?.filter((a): a is string => Boolean(a)) ?? [])];
  if (addresses.length === 0 && collections.length === 0) return false;
  try {
    await indexer.watch({ addresses, collections });
    return true;
  } catch (e) {
    console.warn(`[indexer] watch registration failed: ${e instanceof Error ? e.message : e}`);
    return false;
  }
}
