import { loadKeypair, ensureBalance, explorerAddress } from "./lib.js";

/** Top up the seed wallet with Devnet SOL. */
async function main() {
  const keypair = loadKeypair(true);
  const address = keypair.publicKey.toBase58();
  console.log("Wallet:", address);

  const balance = await ensureBalance(keypair.publicKey, 2);
  console.log(`Balance: ${balance.toFixed(3)} SOL`);
  console.log("Explorer:", explorerAddress(address));
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
