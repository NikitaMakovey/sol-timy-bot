export interface PublicUser {
  wallet: string;
  displayName: string | null;
  avatarUrl: string | null;
}

export interface User extends PublicUser {
  bio: string | null;
  contact: string | null;
}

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
  /** Sale PDA of the timy_escrow program (derived from host + event id; exists on chain once the host signs create_sale) */
  escrowSale: string;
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
  status: "pending" | "fulfilled" | "failed";
  priceLamports: number;
  nftMint: string | null;
  /** The atomic `timy_escrow::buy` transaction (payment + NFT delivery) */
  buySig: string | null;
  failReason: string | null;
  createdAt: string;
}

/** Returned by POST /events/:id/orders (contract §3). */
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

/** Escrow parameters attached to an event by the server. */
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
  escrow: EscrowIntent;
}

export interface Ticket {
  id: string;
  nftMint: string;
  acquiredAt: string;
  checkedInAt: string | null;
  event: EventTeaser;
}

export interface DashboardResponse {
  escrow: EventEscrowInfo & {
    /** On-chain Sale state; `null` = could not be read (RPC down) */
    onChain:
      | { initialized: false }
      | {
          initialized: true;
          host: string;
          payout: string;
          collection: string;
          priceLamports: number;
          maxPerWallet: number;
          listed: number;
          sold: number;
          withdrawn: number;
          paused: boolean;
        }
      | null;
  };
  soldCount: number;
  checkedInCount: number;
  orders: Array<{
    id: string;
    status: Order["status"];
    priceLamports: number;
    nftMint: string | null;
    buySig: string | null;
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
