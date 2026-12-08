import type { PublicKey } from "@solana/web3.js";
import { connection } from "./lib/solana.js";
import { transferFromTreasury } from "./lib/transfer.js";
import { getCollectionInfo, type AssetInfo, type CollectionInfo } from "./lib/assets.js";
import { verifyPayment } from "./lib/payment.js";
import { fetchSaleAccount, fetchTxLogs, type ConfirmedTxLogs, type SaleAccount } from "./lib/escrow.js";

/**
 * Side-effecting chain operations the routes depend on. Production wiring is
 * `defaultServices()`; tests pass overrides to `buildApp({ services })` so
 * no key ever signs and no RPC is hit (see scripts/integration-chain-events.ts).
 */
export interface Services {
  /** Treasury mode: send one asset from the treasury to the buyer; returns the tx signature. */
  transferFromTreasury(asset: AssetInfo, to: string): Promise<string>;
  /** Proves a collection exists and lists its authorities. */
  getCollectionInfo(address: string): Promise<CollectionInfo>;
  /** Treasury mode `/confirm`: verify a client-reported memo payment. */
  verifyPayment(params: Parameters<typeof verifyPayment>[0]): Promise<void>;
  /** Escrow mode: read the on-chain `Sale` account (`null` = not created yet). */
  fetchSaleAccount(sale: PublicKey): Promise<SaleAccount | null>;
  /** Escrow mode `/confirm`: fetch a tx's logs at `confirmed`. */
  fetchTxLogs(signature: string): Promise<ConfirmedTxLogs | null>;
}

export function defaultServices(): Services {
  return {
    transferFromTreasury,
    getCollectionInfo,
    verifyPayment,
    fetchSaleAccount: (sale) => fetchSaleAccount(connection, sale),
    fetchTxLogs: (signature) => fetchTxLogs(connection, signature),
  };
}

declare module "fastify" {
  interface FastifyInstance {
    services: Services;
  }
}
