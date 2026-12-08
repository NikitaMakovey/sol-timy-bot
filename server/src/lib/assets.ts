import { publicKey } from "@metaplex-foundation/umi";
import {
  fetchCollection,
  fetchAssetsByOwner,
  fetchAsset,
} from "@metaplex-foundation/mpl-core";
import { umi } from "./solana.js";
import { env } from "../env.js";
import { AppError, badRequest } from "./errors.js";
import { indexer, toAssetInfo, type IndexerClient } from "./indexer.js";

/**
 * Chain reads. The platform never mints — it only answers three questions:
 *  1. is this a real collection the host controls?          (verifyCollection)
 *  2. which collection assets does wallet X hold right now? (listAssetsOwnedBy)
 *  3. who owns asset Y and which collection is it in?       (getAssetInfo)
 *
 * Preferred path is the DAS API (works for Core + Token-Metadata). Without a
 * DAS_RPC_URL we fall back to mpl-core account scans on the plain RPC, which
 * covers Core collections — enough to run the whole demo keylessly.
 *
 * When INDEXER_URL is set, (2) and (3) are answered by timy-indexer first
 * (O(1) reads from its slot-versioned ownership table); any indexer error,
 * timeout or "unknown asset" falls back to the DAS/RPC path below. Owner
 * listings come from the indexer only for collections it reports as watched
 * AND snapshotted: an empty list from an indexer that never indexed the
 * collection (Token-Metadata, or a Core collection not backfilled yet) would
 * otherwise read as "holds nothing".
 */

function indexerFallback(what: string, e: unknown): void {
  console.warn(`[assets] indexer ${what} failed, falling back to RPC: ${e instanceof Error ? e.message : e}`);
}

export interface AssetInfo {
  id: string;
  name: string;
  image: string | null;
  owner: string;
  collection: string | null;
  standard: "core" | "tm";
  compressed: boolean;
  programmable: boolean;
}

export interface CollectionInfo {
  address: string;
  name: string;
  standard: "core" | "tm";
  /** wallets that count as "controlling" the collection (update authority / owner of the collection NFT) */
  authorities: string[];
}

async function dasCall<T>(method: string, params: unknown): Promise<T> {
  if (!env.dasRpcUrl) throw new Error("DAS not configured");
  const res = await fetch(env.dasRpcUrl, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ jsonrpc: "2.0", id: "timy", method, params }),
  });
  if (!res.ok) throw new Error(`DAS ${method} HTTP ${res.status}`);
  const json = (await res.json()) as { result?: T; error?: { message: string } };
  if (json.error) throw new Error(`DAS ${method}: ${json.error.message}`);
  return json.result as T;
}

/* eslint-disable @typescript-eslint/no-explicit-any */
function mapDasAsset(a: any): AssetInfo {
  const group = (a.grouping ?? []).find((g: any) => g.group_key === "collection");
  return {
    id: a.id,
    name: a.content?.metadata?.name ?? "Untitled",
    image: a.content?.links?.image ?? a.content?.files?.[0]?.uri ?? null,
    owner: a.ownership?.owner ?? "",
    collection: group?.group_value ?? null,
    standard: a.interface === "MplCoreAsset" ? "core" : "tm",
    compressed: Boolean(a.compression?.compressed),
    programmable: a.interface === "ProgrammableNFT",
  };
}

function mapCoreAsset(a: {
  publicKey: unknown;
  name: string;
  owner: unknown;
  updateAuthority: { type: string; address?: unknown };
}): AssetInfo {
  return {
    id: String(a.publicKey),
    name: a.name,
    image: null, // resolving image needs the off-chain uri; DAS provides it, GPA path skips it
    owner: String(a.owner),
    collection:
      a.updateAuthority.type === "Collection" && a.updateAuthority.address
        ? String(a.updateAuthority.address)
        : null,
    standard: "core",
    compressed: false,
    programmable: false,
  };
}

export async function getCollectionInfo(address: string): Promise<CollectionInfo> {
  // Core first: cheap single-account fetch, works on any RPC.
  try {
    const col = await fetchCollection(umi, publicKey(address));
    return {
      address,
      name: col.name,
      standard: "core",
      authorities: [String(col.updateAuthority)],
    };
  } catch {
    /* not a Core collection — try DAS for Token-Metadata */
  }
  if (!env.dasRpcUrl) {
    throw badRequest(
      "collection_not_found",
      "Address is not a Metaplex Core collection on this network. Token-Metadata collections require DAS_RPC_URL to be configured.",
    );
  }
  let asset: any;
  try {
    asset = await dasCall<any>("getAsset", { id: address });
  } catch {
    throw badRequest("collection_not_found", "No collection found at this address on Devnet.");
  }
  const authorities: string[] = (asset.authorities ?? []).map((x: any) => x.address);
  if (asset.ownership?.owner) authorities.push(asset.ownership.owner);
  return {
    address,
    name: asset.content?.metadata?.name ?? "Unnamed collection",
    standard: asset.interface === "MplCoreCollection" ? "core" : "tm",
    authorities,
  };
}

/** Collections the indexer has confirmed as synced (it never un-syncs one). */
const syncedCollections = new Set<string>();

/** Is the indexer's ownership data for `collection` complete? Cached once true. */
export async function indexerHasCollection(client: IndexerClient, collection: string): Promise<boolean> {
  if (syncedCollections.has(collection)) return true;
  const s = await client.collectionStatus(collection);
  const synced = s.watched && s.snapshotSlot !== null;
  if (synced) syncedCollections.add(collection);
  return synced;
}

/** Test hook. */
export function resetIndexerCollectionCache(): void {
  syncedCollections.clear();
}

/** All assets of `collection` currently held by `owner`. */
export async function listAssetsOwnedBy(
  owner: string,
  collection: string,
  client: IndexerClient | null = indexer,
): Promise<AssetInfo[]> {
  if (client) {
    let items: AssetInfo[] | null = null;
    try {
      if (await indexerHasCollection(client, collection)) {
        items = (await client.listOwnerAssets(owner, collection))
          .map(toAssetInfo)
          .filter((a) => a.collection === collection && a.owner === owner && !a.compressed);
      }
    } catch (e) {
      indexerFallback("listOwnerAssets", e);
    }
    if (items) return items;
  }
  return listAssetsOwnedByRpc(owner, collection);
}

/** Chain (DAS / mpl-core scan) only — never the indexer. */
export async function listAssetsOwnedByRpc(owner: string, collection: string): Promise<AssetInfo[]> {
  if (env.dasRpcUrl) {
    const result = await dasCall<{ items: any[] }>("searchAssets", {
      ownerAddress: owner,
      grouping: ["collection", collection],
      page: 1,
      limit: 1000,
    });
    return (result.items ?? []).map(mapDasAsset).filter((a) => !a.compressed);
  }
  const assets = await fetchAssetsByOwner(umi, publicKey(owner));
  return assets.map(mapCoreAsset).filter((a) => a.collection === collection);
}

export async function getAssetInfo(id: string): Promise<AssetInfo | null> {
  if (indexer) {
    try {
      const dto = await indexer.getAsset(id);
      // null = not indexed (e.g. collection not watched yet) — ask the chain.
      if (dto) return toAssetInfo(dto);
    } catch (e) {
      indexerFallback("getAsset", e);
    }
  }
  return getAssetInfoRpc(id);
}

async function getAssetInfoRpc(id: string): Promise<AssetInfo | null> {
  if (env.dasRpcUrl) {
    try {
      const asset = await dasCall<any>("getAsset", { id });
      return mapDasAsset(asset);
    } catch {
      return null;
    }
  }
  try {
    const a = await fetchAsset(umi, publicKey(id));
    return mapCoreAsset(a);
  } catch {
    return null;
  }
}

/** Does `wallet` currently hold at least one asset of `collection`? */
export async function holdsCollectionAsset(
  wallet: string,
  collection: string,
): Promise<boolean> {
  try {
    const assets = await listAssetsOwnedBy(wallet, collection);
    return assets.length > 0;
  } catch (e) {
    if (e instanceof AppError) throw e;
    throw new AppError(502, "chain_unavailable", "Could not verify on-chain ownership");
  }
}
