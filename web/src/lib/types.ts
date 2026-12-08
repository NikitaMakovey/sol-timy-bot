export interface PublicUser {
  wallet: string;
  displayName: string | null;
  avatarUrl: string | null;
}

export interface User extends PublicUser {
  bio: string | null;
  contact: string | null;
}

export type SellMode = "treasury" | "escrow" | "host_signed";

export interface EventTeaser {
  id: string;
  title: string;
  description: string;
  bannerUrl: string | null;
  startDay: string;
  durationMinutes: number;
  locationName: string;
  priceLamports: number;
  collectionAddress: string;
  collectionName: string | null;
  sellMode: SellMode;
  /** Sale PDA of the timy_escrow program (sellMode = "escrow"); null until the host signs create_sale */
  escrowSale?: string | null;
  status: "draft" | "published" | "ended";
  hostWallet: string;
  host: PublicUser | null;
  createdAt: string;
  soldCount?: number;
  orderCount?: number;
}

export interface Participant extends PublicUser {
  checkedIn: boolean;
}

export interface GatedContent {
  startAt: string;
  locationAddress: string;
  lat: number | null;
  lng: number | null;
  participants: Participant[];
}

export interface MyTicketRef {
  id: string;
  nftMint: string;
  checkedInAt: string | null;
}

export interface EventDetailResponse {
  event: EventTeaser;
  inventory: { remaining: number; sold: number; capacity: number } | null;
  viewer: { wallet: string | null; isHost: boolean; isHolder: boolean; myTickets: MyTicketRef[] };
  gated: GatedContent | null;
}

export interface Order {
  id: string;
  eventId: string;
  status: "pending" | "paid" | "fulfilled" | "refund_due" | "failed";
  priceLamports: number;
  nftMint: string | null;
  paymentSig: string | null;
  transferSig: string | null;
  failReason: string | null;
  createdAt: string;
}

export interface PaymentIntent {
  payTo: string;
  lamports: number;
  memo: string;
}

/** Returned by POST /events/:id/orders for sellMode = "escrow" (contract §3). */
export interface EscrowIntent {
  mode: "escrow";
  programId: string;
  sale: string;
  /** Core asset reserved for this order (held by the Sale PDA) */
  asset: string;
  /** 32-byte order_ref = utf8(Order.id) zero-padded; hex-encoded when orderRefEncoding = "hex" */
  orderRef: string;
  orderRefEncoding?: "hex" | "utf8";
  collection?: string;
  payout?: string;
  receipt?: string;
  priceLamports?: number;
  /** u64 decimal string: the `max_price_lamports` the buy ix carries (= the quoted on-chain price) */
  maxPriceLamports?: string;
}

/** Escrow parameters attached to an event by the server (sellMode = "escrow"). */
export interface EventEscrowInfo {
  programId: string;
  sale: string;
  eventIdHex: string;
  payout: string;
  collection: string;
  priceLamports: number;
}

export interface CreateOrderResponse {
  order: Order;
  payment: PaymentIntent | null;
  escrow?: EscrowIntent | null;
}

export interface Ticket {
  id: string;
  nftMint: string;
  acquiredAt: string;
  checkedInAt: string | null;
  event: EventTeaser;
}

export interface DashboardResponse {
  sellerWallet: string | null;
  inventory: { available: Array<{ id: string; name: string; image: string | null }>; error: string | null };
  soldCount: number;
  checkedInCount: number;
  orders: Array<{
    id: string;
    status: Order["status"];
    priceLamports: number;
    nftMint: string | null;
    paymentSig: string | null;
    transferSig: string | null;
    failReason: string | null;
    createdAt: string;
    buyer: PublicUser | null;
  }>;
  tickets: Array<{
    nftMint: string;
    acquiredAt: string;
    checkedInAt: string | null;
    holder: PublicUser | null;
  }>;
}

export type CheckinStatus = "admitted" | "already_checked_in" | "not_holder" | "expired" | "invalid";

export interface CheckinResponse {
  status: CheckinStatus;
  message?: string;
  attendee?: PublicUser | null;
  checkedInAt?: string;
  ticket?: { nftMint: string; checkedInAt: string };
}
