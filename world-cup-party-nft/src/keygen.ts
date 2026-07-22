import bs58 from "bs58";
import { loadKeypair, WALLET_FILE, explorerAddress } from "./lib.js";

/**
 * Create (or load) a throwaway Devnet wallet stored in .wallet.json.
 * Never use this key on mainnet.
 */
function main() {
  const keypair = loadKeypair(true);
  const address = keypair.publicKey.toBase58();

  console.log("Devnet wallet ready.");
  console.log("  Address:      ", address);
  console.log("  Secret file:  ", WALLET_FILE, "(git-ignored)");
  console.log("  Base58 secret:", bs58.encode(keypair.secretKey));
  console.log("  Explorer:     ", explorerAddress(address));
  console.log(
    "\nFund it with Devnet SOL via `npm run airdrop` or https://faucet.solana.com"
  );
}

main();
