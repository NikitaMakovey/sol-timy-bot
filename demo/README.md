# Timy — Demo Asset Kit

Ready-to-use, on-brand assets for the demo presentation of **Timy** (NFT-ticketed
events on Solana). All images match the app theme: dark UI, accent purple
`#8b5cff`, Solana mint-green `#14f195`.

Drag these straight into the app during the demo — banners upload on the **Create
Event** screen, avatars on the **Profile** screen.

## Contents

### `banners/` — event banners (16:9, upload on Create Event)
| File | Suggested event |
|---|---|
| `banner-builders-meetup.png` | Solana Builders Meetup |
| `banner-night-concert.png` | Night Concert / DJ set |
| `banner-nft-gallery.png` | NFT Art Gallery Opening |
| `banner-hackathon.png` | Web3 Hackathon / Workshop |

### `avatars/` — profile pictures (1:1, upload on Profile)
| File | Suggested persona |
|---|---|
| `avatar-host-ana.png` | Host — "Ana from Lisbon" |
| `avatar-host-david.png` | Host — event organizer |
| `avatar-participant-marco.png` | Participant / buyer |
| `avatar-participant-sofia.png` | Participant / buyer |

### `brand/` — Timy branding (for slides / title card)
| File | Use |
|---|---|
| `timy-logo-icon.png` | App icon / logo mark (1:1) |
| `timy-title-card.png` | Presentation cover / title slide (16:9) |

### `nft/` — ticket NFT art ("World Cup Party" soccer balls, 1:1)
| File | Ball |
|---|---|
| `classic-ball.png` | Classic Telstar |
| `golden-trophy-ball.png` | Golden Trophy |
| `samba-ball.png` | Samba |
| `albiceleste-ball.png` | Albiceleste |
| `neon-disco-ball.png` | Neon Disco |
| `flame-ball.png` | Fireball |

Artwork only — `npm run seed:collection` mints placeholder-metadata Core assets
and does not upload these. Use them as asset images if you host your own
metadata JSON.

## Demo flow reminder
1. **Host** connects wallet → set Profile (use a host avatar) → Create Event (use a banner)
   → sign the escrow sale → deposit ticket NFTs from the dashboard.
2. **Participant** (2nd wallet) sets Profile (use a participant avatar) → buys ticket.
3. Page unlocks with the rotating ticket QR; **Host → Scanner** checks them in.
