/**
 * Opt-in check of the Core account decoders and GPA filters against REAL
 * mpl-core accounts on devnet (layouts in docs/ARCHITECTURE-rust.md §1 "Core
 * account parsing"). Self-discovering: picks a devnet CollectionV1 that has
 * member assets, so it doesn't depend on any one account surviving.
 * Skipped unless LIVE_DEVNET=1:   LIVE_DEVNET=1 npm test -w web
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { Connection, PublicKey } from "@solana/web3.js";
import {
  CORE_KEY_ASSET_V1,
  CORE_KEY_COLLECTION_V1,
  MPL_CORE_PROGRAM_ID,
  coreAssetFilters,
  decodeCoreAsset,
  fetchCoreAssetsOwnedBy,
  fetchCoreCollection,
} from "../src/lib/escrow.ts";
import bs58 from "bs58";

const live = process.env.LIVE_DEVNET === "1";
const RPC = process.env.DEVNET_RPC_URL ?? "https://api.devnet.solana.com";

test("devnet: CollectionV1/AssetV1 decode + owner/collection GPA filters", { skip: !live, timeout: 120_000 }, async () => {
  const connection = new Connection(RPC, "confirmed");
  const keyFilter = (key: number) => ({ memcmp: { offset: 0, bytes: bs58.encode(Uint8Array.of(key)) } });

  // Collections without plugins (exactly the fields of the contract layout + small strings).
  const collections = await connection.getProgramAccounts(MPL_CORE_PROGRAM_ID, {
    dataSlice: { offset: 0, length: 0 },
    filters: [keyFilter(CORE_KEY_COLLECTION_V1)],
  });
  assert.ok(collections.length > 0, "devnet has Core collections");

  let checked = 0;
  for (const { pubkey: collection } of collections.slice(0, 25)) {
    // Assets in this collection: reuse the collection filter from coreAssetFilters (offset 33).
    const [, , uaFilter] = coreAssetFilters(PublicKey.default, collection);
    const members = await connection.getProgramAccounts(MPL_CORE_PROGRAM_ID, {
      filters: [keyFilter(CORE_KEY_ASSET_V1), uaFilter],
    });
    if (members.length === 0) continue;

    const col = await fetchCoreCollection(connection, collection);
    assert.ok(col, `${collection.toBase58()} decodes as CollectionV1`);
    assert.ok(col.name.length > 0 && col.numMinted >= col.currentSize, "collection counters sane");

    const first = decodeCoreAsset(members[0].pubkey.toBase58(), members[0].account.data);
    assert.equal(first.updateAuthority.kind, "collection");
    assert.ok(first.updateAuthority.kind === "collection" && first.updateAuthority.address.equals(collection));

    const owned = await fetchCoreAssetsOwnedBy(connection, first.owner, collection);
    assert.ok(owned.some((a) => a.id === first.id), "owner+collection filters return the asset");
    assert.ok(owned.every((a) => a.owner.equals(first.owner)));
    checked++;
    break;
  }
  assert.equal(checked, 1, "found a devnet Core collection with assets to check");
});
