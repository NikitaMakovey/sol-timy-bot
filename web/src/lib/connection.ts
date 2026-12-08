import { Connection } from "@solana/web3.js";
import { RPC_URL } from "./config";

/** Shared read/confirm connection (devnet by default, see VITE_RPC_URL). */
export const connection = new Connection(RPC_URL, "confirmed");
