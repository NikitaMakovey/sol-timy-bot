-- AlterTable
ALTER TABLE "Event" ADD COLUMN "escrowSale" TEXT;

-- CreateTable
CREATE TABLE "ProcessedChainEvent" (
    "id" TEXT NOT NULL PRIMARY KEY,
    "kind" TEXT NOT NULL,
    "signature" TEXT NOT NULL,
    "orderId" TEXT,
    "outcome" TEXT NOT NULL,
    "receivedAt" DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    "revertedAt" DATETIME
);

-- CreateIndex
CREATE INDEX "ProcessedChainEvent_signature_idx" ON "ProcessedChainEvent"("signature");

-- CreateIndex
CREATE INDEX "ProcessedChainEvent_orderId_idx" ON "ProcessedChainEvent"("orderId");

-- CreateIndex
CREATE UNIQUE INDEX "Event_escrowSale_key" ON "Event"("escrowSale");

