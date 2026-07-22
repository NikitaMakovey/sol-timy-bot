import { PublicKey } from "@solana/web3.js";
import {
  getAssociatedTokenAddressSync,
  getOrCreateAssociatedTokenAccount,
  transferChecked,
} from "@solana/spl-token";
import { publicKey } from "@metaplex-foundation/umi";
import { transferV1 } from "@metaplex-foundation/mpl-core";
import bs58 from "bs58";
import { connection, treasury, umi } from "./solana.js";
import type { AssetInfo } from "./assets.js";
import { AppError } from "./errors.js";

/**
 * Transfers one EXISTING asset from the treasury to a buyer (primary sale,
 * spec §6.3/§8). This is the only place the platform signs a chain write —
 * and it is always a transfer, never a mint.
 */
export async function transferFromTreasury(asset: AssetInfo, to: string): Promise<string> {
  if (!treasury) {
    throw new AppError(503, "treasury_unavailable", "Treasury key not configured on server");
  }
  if (asset.compressed) {
    throw new AppError(501, "unsupported_asset", "Compressed NFTs are not supported for sales");
  }
  if (asset.programmable) {
    throw new AppError(501, "unsupported_asset", "Programmable NFTs (pNFT) are not supported for sales");
  }

  if (asset.standard === "core") {
    const result = await transferV1(umi, {
      asset: publicKey(asset.id),
      collection: asset.collection ? publicKey(asset.collection) : undefined,
      newOwner: publicKey(to),
    }).sendAndConfirm(umi);
    return bs58.encode(result.signature);
  }

  // Legacy Token-Metadata NFT: SPL token with supply 1 / decimals 0.
  const mint = new PublicKey(asset.id);
  const dest = new PublicKey(to);
  const sourceAta = getAssociatedTokenAddressSync(mint, treasury.publicKey);
  const destAta = await getOrCreateAssociatedTokenAccount(connection, treasury, mint, dest);
  return transferChecked(
    connection,
    treasury,
    sourceAta,
    mint,
    destAta.address,
    treasury,
    1,
    0,
  );
}
