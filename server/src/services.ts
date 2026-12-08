import type { PublicKey } from "@solana/web3.js";
import { connection } from "./lib/solana.js";
import { getCollectionInfo, type CollectionInfo } from "./lib/assets.js";
import { fetchSaleAccount, fetchTxLogs, type ConfirmedTxLogs, type SaleAccount } from "./lib/escrow.js";

/**
 * Chain reads the routes depend on. Production wiring is `defaultServices()`;
 * tests pass overrides to `buildApp({ services })` so no RPC is hit (see
 * scripts/integration-chain-events.ts). The server never signs a transaction.
 */
export interface Services {
  /** Proves a Metaplex Core collection exists and returns its update authority. */
  getCollectionInfo(address: string): Promise<CollectionInfo>;
  /** Read the on-chain `Sale` account (`null` = not created yet). */
  fetchSaleAccount(sale: PublicKey): Promise<SaleAccount | null>;
  /** `/orders/:id/confirm`: fetch a tx's logs at `confirmed`. */
  fetchTxLogs(signature: string): Promise<ConfirmedTxLogs | null>;
}

export function defaultServices(): Services {
  return {
    getCollectionInfo,
    fetchSaleAccount: (sale) => fetchSaleAccount(connection, sale),
    fetchTxLogs: (signature) => fetchTxLogs(connection, signature),
  };
}

declare module "fastify" {
  interface FastifyInstance {
    services: Services;
  }
}
