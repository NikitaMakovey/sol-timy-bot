/**
 * Declarative definition of the "World Cup Party" test collection.
 *
 * The seed script reads this file to upload art + metadata and mint the
 * collection NFT plus one NFT per soccer ball on Solana Devnet.
 */

export const SYMBOL = "WCP";

/** Royalty in basis points (500 = 5%). Test value only. */
export const SELLER_FEE_BASIS_POINTS = 500;

/** The parent collection NFT. */
export const COLLECTION = {
  name: "World Cup Party",
  description:
    "A festive test collection of soccer balls minted on Solana Devnet to " +
    "celebrate the World Cup Party. Each ball is a unique NFT with its own " +
    "theme and rarity. For demo/testing only — no real-world value.",
  image: "classic-ball.png",
  external_url: "https://phantom.com",
};

export interface BallDefinition {
  /** File name inside assets/images. */
  image: string;
  /** On-chain name. Token Metadata caps this at 32 bytes. */
  onChainName: string;
  /** Full descriptive name stored in the off-chain JSON metadata. */
  name: string;
  description: string;
  attributes: { trait_type: string; value: string }[];
}

/** The individual soccer-ball NFTs that belong to the collection. */
export const BALLS: BallDefinition[] = [
  {
    image: "classic-ball.png",
    onChainName: "WCP #1 Classic Telstar",
    name: "World Cup Party #1 — Classic Telstar",
    description:
      "The timeless black-and-white ball. Where every football story begins.",
    attributes: [
      { trait_type: "Edition", value: "Classic" },
      { trait_type: "Team", value: "Neutral" },
      { trait_type: "Color", value: "Black & White" },
      { trait_type: "Vibe", value: "Traditional" },
      { trait_type: "Rarity", value: "Common" },
    ],
  },
  {
    image: "golden-trophy-ball.png",
    onChainName: "WCP #2 Golden Trophy",
    name: "World Cup Party #2 — Golden Trophy",
    description:
      "A champion's ball forged in gold. Reserved for the winners of the party.",
    attributes: [
      { trait_type: "Edition", value: "Trophy" },
      { trait_type: "Team", value: "Champions" },
      { trait_type: "Color", value: "Gold" },
      { trait_type: "Vibe", value: "Victory" },
      { trait_type: "Rarity", value: "Legendary" },
    ],
  },
  {
    image: "samba-ball.png",
    onChainName: "WCP #3 Samba",
    name: "World Cup Party #3 — Samba",
    description:
      "Green and yellow carnival energy. Play beautiful, dance beautiful.",
    attributes: [
      { trait_type: "Edition", value: "Nation" },
      { trait_type: "Team", value: "Brazil" },
      { trait_type: "Color", value: "Green & Yellow" },
      { trait_type: "Vibe", value: "Carnival" },
      { trait_type: "Rarity", value: "Rare" },
    ],
  },
  {
    image: "albiceleste-ball.png",
    onChainName: "WCP #4 Albiceleste",
    name: "World Cup Party #4 — Albiceleste",
    description:
      "Sky-blue and white stripes under a golden sun. Passion on the pitch.",
    attributes: [
      { trait_type: "Edition", value: "Nation" },
      { trait_type: "Team", value: "Argentina" },
      { trait_type: "Color", value: "Sky Blue & White" },
      { trait_type: "Vibe", value: "Passion" },
      { trait_type: "Rarity", value: "Rare" },
    ],
  },
  {
    image: "neon-disco-ball.png",
    onChainName: "WCP #5 Neon Disco",
    name: "World Cup Party #5 — Neon Disco",
    description:
      "When the final whistle blows, the party lights come on. Glow all night.",
    attributes: [
      { trait_type: "Edition", value: "Party" },
      { trait_type: "Team", value: "Neutral" },
      { trait_type: "Color", value: "Neon" },
      { trait_type: "Vibe", value: "Party" },
      { trait_type: "Rarity", value: "Epic" },
    ],
  },
  {
    image: "flame-ball.png",
    onChainName: "WCP #6 Fireball",
    name: "World Cup Party #6 — Fireball",
    description:
      "Struck so hard it caught fire. Pure energy in the top corner.",
    attributes: [
      { trait_type: "Edition", value: "Party" },
      { trait_type: "Team", value: "Neutral" },
      { trait_type: "Color", value: "Fire" },
      { trait_type: "Vibe", value: "Energy" },
      { trait_type: "Rarity", value: "Epic" },
    ],
  },
];
