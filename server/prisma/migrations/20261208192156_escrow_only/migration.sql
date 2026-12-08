-- Escrow becomes the only sale path: the custodial treasury mode (server-held
-- transfer key, SOL+Memo payments, two-step pay-then-transfer) is removed.
--
--  * Event.sellMode is dropped; Event.escrowSale (Sale PDA) becomes required.
--  * Order.paymentSig + Order.transferSig (both = the atomic `buy` tx for
--    escrow orders) collapse into Order.buySig (indexed, not unique).
--  * Order.status is now pending | fulfilled | failed.
--
-- Rows created by the removed treasury / host_signed modes cannot be
-- represented (no Sale PDA) and are deleted together with their orders,
-- tickets and webhook ledger rows. Dev/demo data only.

DELETE FROM "ProcessedChainEvent" WHERE "orderId" IN (
    SELECT "id" FROM "Order" WHERE "eventId" IN (
        SELECT "id" FROM "Event" WHERE "sellMode" <> 'escrow' OR "escrowSale" IS NULL));
DELETE FROM "ProcessedChainEvent" WHERE "kind" = 'payment';
DELETE FROM "Ticket" WHERE "eventId" IN (
    SELECT "id" FROM "Event" WHERE "sellMode" <> 'escrow' OR "escrowSale" IS NULL);
DELETE FROM "Order" WHERE "eventId" IN (
    SELECT "id" FROM "Event" WHERE "sellMode" <> 'escrow' OR "escrowSale" IS NULL);
DELETE FROM "Event" WHERE "sellMode" <> 'escrow' OR "escrowSale" IS NULL;

-- Treasury-only order states never occur for escrow orders; normalise defensively.
UPDATE "Order" SET "status" = 'failed', "closedAt" = COALESCE("closedAt", CURRENT_TIMESTAMP)
    WHERE "status" NOT IN ('pending', 'fulfilled', 'failed');

-- RedefineTables
PRAGMA defer_foreign_keys=ON;
PRAGMA foreign_keys=OFF;
CREATE TABLE "new_Event" (
    "id" TEXT NOT NULL PRIMARY KEY,
    "hostWallet" TEXT NOT NULL,
    "title" TEXT NOT NULL,
    "description" TEXT NOT NULL,
    "bannerUrl" TEXT,
    "startAt" DATETIME NOT NULL,
    "durationMinutes" INTEGER NOT NULL,
    "locationName" TEXT NOT NULL,
    "locationAddress" TEXT NOT NULL,
    "lat" REAL,
    "lng" REAL,
    "priceLamports" BIGINT NOT NULL DEFAULT 0,
    "payoutWallet" TEXT NOT NULL,
    "collectionAddress" TEXT NOT NULL,
    "collectionName" TEXT,
    "escrowSale" TEXT NOT NULL,
    "status" TEXT NOT NULL DEFAULT 'published',
    "createdAt" DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CONSTRAINT "Event_hostWallet_fkey" FOREIGN KEY ("hostWallet") REFERENCES "User" ("wallet") ON DELETE RESTRICT ON UPDATE CASCADE
);
INSERT INTO "new_Event" ("bannerUrl", "collectionAddress", "collectionName", "createdAt", "description", "durationMinutes", "escrowSale", "hostWallet", "id", "lat", "lng", "locationAddress", "locationName", "payoutWallet", "priceLamports", "startAt", "status", "title") SELECT "bannerUrl", "collectionAddress", "collectionName", "createdAt", "description", "durationMinutes", "escrowSale", "hostWallet", "id", "lat", "lng", "locationAddress", "locationName", "payoutWallet", "priceLamports", "startAt", "status", "title" FROM "Event";
DROP TABLE "Event";
ALTER TABLE "new_Event" RENAME TO "Event";
CREATE UNIQUE INDEX "Event_escrowSale_key" ON "Event"("escrowSale");
CREATE INDEX "Event_status_startAt_idx" ON "Event"("status", "startAt");
CREATE INDEX "Event_hostWallet_idx" ON "Event"("hostWallet");
CREATE TABLE "new_Order" (
    "id" TEXT NOT NULL PRIMARY KEY,
    "eventId" TEXT NOT NULL,
    "buyerWallet" TEXT NOT NULL,
    "status" TEXT NOT NULL,
    "priceLamports" BIGINT NOT NULL,
    "buySig" TEXT,
    "nftMint" TEXT,
    "failReason" TEXT,
    "createdAt" DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    "closedAt" DATETIME,
    CONSTRAINT "Order_eventId_fkey" FOREIGN KEY ("eventId") REFERENCES "Event" ("id") ON DELETE RESTRICT ON UPDATE CASCADE,
    CONSTRAINT "Order_buyerWallet_fkey" FOREIGN KEY ("buyerWallet") REFERENCES "User" ("wallet") ON DELETE RESTRICT ON UPDATE CASCADE
);
INSERT INTO "new_Order" ("buyerWallet", "buySig", "closedAt", "createdAt", "eventId", "failReason", "id", "nftMint", "priceLamports", "status") SELECT "buyerWallet", COALESCE("transferSig", "paymentSig"), "closedAt", "createdAt", "eventId", "failReason", "id", "nftMint", "priceLamports", "status" FROM "Order";
DROP TABLE "Order";
ALTER TABLE "new_Order" RENAME TO "Order";
CREATE INDEX "Order_eventId_status_idx" ON "Order"("eventId", "status");
CREATE INDEX "Order_buyerWallet_idx" ON "Order"("buyerWallet");
CREATE INDEX "Order_buySig_idx" ON "Order"("buySig");
PRAGMA foreign_keys=ON;
PRAGMA defer_foreign_keys=OFF;
