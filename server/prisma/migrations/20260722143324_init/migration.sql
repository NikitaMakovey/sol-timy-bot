-- CreateTable
CREATE TABLE "User" (
    "wallet" TEXT NOT NULL PRIMARY KEY,
    "displayName" TEXT,
    "avatarUrl" TEXT,
    "bio" TEXT,
    "contact" TEXT,
    "createdAt" DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);

-- CreateTable
CREATE TABLE "Event" (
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
    "sellMode" TEXT NOT NULL DEFAULT 'treasury',
    "status" TEXT NOT NULL DEFAULT 'published',
    "createdAt" DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CONSTRAINT "Event_hostWallet_fkey" FOREIGN KEY ("hostWallet") REFERENCES "User" ("wallet") ON DELETE RESTRICT ON UPDATE CASCADE
);

-- CreateTable
CREATE TABLE "Order" (
    "id" TEXT NOT NULL PRIMARY KEY,
    "eventId" TEXT NOT NULL,
    "buyerWallet" TEXT NOT NULL,
    "status" TEXT NOT NULL,
    "priceLamports" BIGINT NOT NULL,
    "paymentSig" TEXT,
    "transferSig" TEXT,
    "nftMint" TEXT,
    "failReason" TEXT,
    "createdAt" DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    "closedAt" DATETIME,
    CONSTRAINT "Order_eventId_fkey" FOREIGN KEY ("eventId") REFERENCES "Event" ("id") ON DELETE RESTRICT ON UPDATE CASCADE,
    CONSTRAINT "Order_buyerWallet_fkey" FOREIGN KEY ("buyerWallet") REFERENCES "User" ("wallet") ON DELETE RESTRICT ON UPDATE CASCADE
);

-- CreateTable
CREATE TABLE "Ticket" (
    "id" TEXT NOT NULL PRIMARY KEY,
    "eventId" TEXT NOT NULL,
    "wallet" TEXT NOT NULL,
    "nftMint" TEXT NOT NULL,
    "acquiredAt" DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    "checkedInAt" DATETIME,
    "checkedInBy" TEXT,
    CONSTRAINT "Ticket_eventId_fkey" FOREIGN KEY ("eventId") REFERENCES "Event" ("id") ON DELETE RESTRICT ON UPDATE CASCADE,
    CONSTRAINT "Ticket_wallet_fkey" FOREIGN KEY ("wallet") REFERENCES "User" ("wallet") ON DELETE RESTRICT ON UPDATE CASCADE
);

-- CreateIndex
CREATE INDEX "Event_status_startAt_idx" ON "Event"("status", "startAt");

-- CreateIndex
CREATE INDEX "Event_hostWallet_idx" ON "Event"("hostWallet");

-- CreateIndex
CREATE UNIQUE INDEX "Order_paymentSig_key" ON "Order"("paymentSig");

-- CreateIndex
CREATE INDEX "Order_eventId_status_idx" ON "Order"("eventId", "status");

-- CreateIndex
CREATE INDEX "Order_buyerWallet_idx" ON "Order"("buyerWallet");

-- CreateIndex
CREATE UNIQUE INDEX "Ticket_nftMint_key" ON "Ticket"("nftMint");

-- CreateIndex
CREATE INDEX "Ticket_eventId_idx" ON "Ticket"("eventId");

-- CreateIndex
CREATE INDEX "Ticket_wallet_idx" ON "Ticket"("wallet");
