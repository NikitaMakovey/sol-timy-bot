import { env } from "./env.js";
import { db } from "./db.js";
import { buildApp } from "./app.js";
import { indexer, registerWatch } from "./lib/indexer.js";

/** Re-announce every live event's Sale PDA + collection to the indexer (best effort). */
async function resyncIndexerWatches(): Promise<void> {
  if (!indexer) return;
  const events = await db.event.findMany({
    where: { status: { in: ["published", "draft"] } },
    select: { collectionAddress: true, escrowSale: true },
  });
  if (events.length === 0) return;
  await registerWatch({
    addresses: events.map((e) => e.escrowSale),
    collections: events.map((e) => e.collectionAddress),
  });
}

async function main(): Promise<void> {
  const app = await buildApp();
  await app.listen({ port: env.port, host: "0.0.0.0" });
  resyncIndexerWatches().catch((e) => app.log.warn({ err: e }, "indexer watch resync failed"));
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
