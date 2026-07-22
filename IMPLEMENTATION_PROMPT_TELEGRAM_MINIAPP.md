# Telegram Mini App + Wallet UI — Implementation Prompt (Iteration 2)

> The next iteration of `IMPLEMENTATION_PROMPT.md`. Iteration 1 built a mobile-first web
> SPA for the **NFT Events Platform on Solana** and left the Telegram Mini App as "future,
> but design for it now" (§9). **This iteration wraps that same app into a real Telegram
> Mini App (TMA) with a native-feeling Wallet UI** — without forking the codebase or
> rewriting the core flows. Hand this document directly to an implementation agent.
>
> **Prerequisite:** the app from Iteration 1 (auth, events, sale/transfer, check-in) exists
> and runs as a responsive SPA. This prompt adds the Telegram shell, the wallet UX, and the
> platform glue on top of it.

---

## 0. Answer first — "do we have a UI kit and libraries for this?" ✅ Yes

The ecosystem is mature and everything we need already exists as maintained npm packages.
Verified July 2026. **No custom native code and no "Telegram wallet clone" is required.**

### 0.1 Telegram Mini App UI kit (the "Wallet UI" native shell)

**Reference UI kit (design source of truth):** the **Telegram UI Kit** produced under TON
Foundation grant [`ton-society/grants-and-bounties#363`](https://github.com/ton-society/grants-and-bounties/issues/363)
by **Xelene Studio** — a comprehensive, adaptive Figma library built on the Telegram design
system (iOS · Android · Desktop · Web), with dark mode and Telegram custom-theme tokens.
Use its component catalog, sizing/spacing, color palettes, typography, and states as the
**design spec** for every screen in this app.

> **Design → code mapping:** the Figma kit from #363 has an **official React
> implementation** — **`@telegram-apps/telegram-ui`** (published by the same
> `telegram-mini-apps-dev` / Xelene Studio team; the sibling engineering grant is
> `#364 "UI Components Library for Telegram Mini Apps"`). So the referenced UI kit and the
> package we install are the **same design system** in Figma and in code. Build against the
> Figma kit for visuals, ship with `@telegram-apps/telegram-ui` for the components.

| Need | Package | Notes |
|---|---|---|
| **Telegram-native UI kit** | **`@telegram-apps/telegram-ui`** | React implementation of the #363 Figma kit. Renders in Telegram's own look & feel (iOS HIG + Material). Ships `AppRoot`, `Button`, `List`, `Section`, `Cell`, `Placeholder`, `Modal`, `FixedLayout`, `Input`, `Tabbar`, `Banner`, etc. Auto-adapts to the active Telegram color scheme. Peer deps: `react`/`react-dom` `^18.2`. Current line: `2.1.x`. Install: `npm i @telegram-apps/telegram-ui` and import `@telegram-apps/telegram-ui/dist/styles.css`, then wrap the app in `<AppRoot>`. |
| **Icons** | `lucide-react` (already in Iteration 1) | Keep; `telegram-ui` also bundles its own icon set. |

**Component catalog to draw from (from the #363 spec — build screens out of these):**
- *Layout:* `AspectRatio`, `Center`, `Container`, `Group`, `Space`, `Stack`, `Tabbar`, `TabbarItem`, `FixedLayout`, `HorizontalScroll`
- *Form:* `Button`, `Input`, `TextInput`, `Textarea`, `Checkbox`, `Radio`, `Switch`, `Slider`, `Chip`, `Select`, `MultiSelect`, `Autocomplete`, `PinInput`, `FileInput`, `DatePicker`, `Rating`, `Fieldset`
- *Navigation:* `Link`, `Breadcrumbs`, `Pagination`, `Steps`, `Tabs`
- *Feedback:* `Loader`, `Snackbar`, `Progress`, `Skeleton`
- *Overlays:* `Affix`, `Tooltip`, `Modal`, `Popover`
- *Data display:* `Accordion`, `Avatar`, `Badge`, `Card`, `Image`, `Spoiler`, `Timeline`, `UsersStack`
- *Typography:* `Blockquote`, `Code`, `List`, `Text`, `Title`
- *Misc:* `Box`, `Divider`

**Underlying design references cited by #363** (for tokens/patterns when a component is
missing): Telegram [Android](https://www.figma.com/community/file/1248594479379883056/telegram-android-ui-kit)
and [iOS](https://www.figma.com/community/file/1248591742072330278/telegram-ios-ui-kit)
Figma UI kits, [WeUI](https://weui.io/), [VKUI](https://vkcom.github.io/VKUI/), and
[Mantine](https://mantine.dev/).

> **Design decision:** the #363 Telegram UI Kit (via `@telegram-apps/telegram-ui`) **is** the
> "Wallet UI" layer — it gives the app the same native chrome users see in Telegram's
> built-in Wallet and other Mini Apps. Prefer these components for **all** app chrome
> (headers, lists, sheets, buttons, tab bar, form inputs, feedback, overlays) and drive
> **all** colors from Telegram theme params (see §3). Fall back to Iteration-1 shadcn/Tailwind
> only for bespoke pieces the kit doesn't cover (event banner cards, ticket QR, camera
> scanner), styled with the same Telegram tokens. Do not ship two clashing visual
> languages — the #363 kit's tokens are the single source of truth.

### 0.2 Telegram Mini App SDK (lifecycle + platform features)

| Need | Package | Notes |
|---|---|---|
| **TMA SDK (React)** | **`@telegram-apps/sdk-react`** | Re-exports `@telegram-apps/sdk`. Provides `init()`, `miniApp.ready()`/`mount()`, `viewport` (expand, safe-area insets, fullscreen), `themeParams`, `backButton`, `mainButton`, `initData`, `useSignal`, `useRawInitData`, `retrieveLaunchParams`, `hapticFeedback`, `openLink`, `shareURL`, cloud storage, etc. |
| **Init-data validation (backend)** | **`@telegram-apps/init-data-node`** | Server-side `validate(rawInitData, botToken)` / `isValid` / `validate3rd`. HMAC-SHA256 signature check + expiry. **Required** — never trust the client `user` object. |
| **Type defs** | `@twa-dev/types` (transitive via UI kit) | Ambient types for `window.Telegram.WebApp` if you touch it directly (prefer the SDK). |

> Naming note: the same project historically published under `@tma.js/*`; the current
> canonical scope is **`@telegram-apps/*`**. Use `@telegram-apps/*` for new code.

### 0.3 Wallet UI + auth inside Telegram

| Need | Package | Notes |
|---|---|---|
| **Wallet connect + embedded wallets** | **`@phantom/react-sdk`** (already in Iteration 1) | Works inside the Telegram webview. Telegram has **no browser extension**, so the default path is **embedded/social login** (`google`, `apple`, `phantom`) which needs only an OAuth redirect — no extension. Ships a built-in **connection modal UI** + `ConnectButton` with `darkTheme`/`lightTheme`. |
| **Mobile deep link to Phantom app** | `deeplink` provider (built into `@phantom/react-sdk`) | Add `"deeplink"` to `providers`; it renders a "Open in Phantom" button **only on mobile when no extension is present** — perfect for Telegram mobile users who already have the Phantom app. |
| Solana calls | `@solana/web3.js` (already in Iteration 1) | Unchanged. Embedded wallets support **`signAndSendTransaction`** only (same caveat as Iteration 1 §6.3). |

**Why Phantom (embedded) and not TON Connect:** TON Connect is Telegram's native wallet
standard, but our tickets are **Solana NFTs**. Phantom Connect's embedded Google/Apple
wallets give us Solana signing inside the extension-less Telegram webview with a polished,
themeable modal — so we keep one wallet stack across web and Telegram. (TON Connect is only
relevant if we ever issue TON assets; out of scope.)

**Net:** UI kit = the TON grant **#363 Telegram UI Kit** shipped as `@telegram-apps/telegram-ui`;
platform SDK = `@telegram-apps/sdk-react`
(+ `@telegram-apps/init-data-node` on the backend); wallet UI = `@phantom/react-sdk`
embedded providers. All maintained, all React 18 compatible, all installable today.

---

## 1. Goal of this iteration

Ship the existing NFT Events Platform as a **Telegram Mini App** that:
1. Launches from a Telegram bot (`t.me/<bot>/<app>`) and feels native (theme, back button,
   main button, haptics, safe areas, expand/fullscreen).
2. Authenticates the user with **both** identities and links them:
   - **Telegram identity** via validated `initData` (who the Telegram user is), and
   - **Solana wallet** via Phantom Connect embedded/social login (what signs on-chain).
3. Reuses **100% of the Iteration-1 flows** (event feed/detail, buy→transfer, My Tickets,
   rotating QR check-in, host dashboard) with no behavioral changes — only the shell,
   navigation chrome, and wallet UX are Telegram-ified.
4. Stays runnable as a **plain web app** too (single codebase, platform detected at runtime).

**Non-goals (this iteration):** rebuilding business logic, TON Connect, Telegram Stars/
payments (payment stays on-chain SOL), notifications/bot conversation design beyond the
launch handshake, App Store/Play distribution.

---

## 2. Architecture: one codebase, thin platform adapter

Keep the app platform-agnostic. Introduce a single adapter boundary so Telegram-specific
code never leaks into feature code.

```
src/
  platform/
    index.ts                 # isTelegram(), getPlatform(): 'telegram' | 'web'
    telegram/
      init.ts                # SDK init(), miniApp mount+ready, viewport expand, bind theme
      theme.ts               # map Telegram themeParams -> CSS variables (shadcn + telegram-ui)
      navigation.ts          # BackButton <-> React Router; MainButton as primary CTA
      haptics.ts             # thin wrapper around hapticFeedback (no-op on web)
      initData.ts            # retrieveRawInitData(), expose to auth layer
    web/
      index.ts               # no-op/browser fallbacks for the same interface
  providers/
    AppProviders.tsx         # AppRoot (telegram-ui) + PhantomProvider + QueryClient + Router
  ...                        # everything else from Iteration 1, unchanged
```

- `platform/index.ts` exposes a **stable interface** (init, theme, back/main button,
  haptics, share, openLink, getInitDataRaw). Telegram and web each implement it; feature
  code imports only the interface.
- Detect Telegram at runtime (SDK `isTMA()` / presence of launch params). When not in
  Telegram, the web adapter returns no-ops and the app behaves exactly like Iteration 1.
- **Do not** gate features behind platform. Both platforms render the same screens; only
  chrome/affordances differ.

---

## 3. Telegram shell integration (frontend)

1. **Boot sequence** (once, at app start, before first paint of app UI):
   - `init()` the SDK, mount + `miniApp.ready()` (stops Telegram's loading spinner),
     `viewport.expand()` (and `requestFullscreen()` where supported), bind CSS safe-area
     insets from `viewport`.
   - Wrap the tree in `@telegram-apps/telegram-ui`'s `<AppRoot>` and import its stylesheet.
   - Read `themeParams` and write them to CSS variables so **shadcn tokens and telegram-ui
     both follow the active Telegram theme** (dark/light, accent, bg, hint, link, button).
     Subscribe to theme changes and re-map live.
2. **Navigation chrome:**
   - Bind Telegram **BackButton** to router history: show it on non-root routes, hide on
     the feed/root; `onClick` → `navigate(-1)`.
   - Use the Telegram **MainButton** as the sticky primary CTA on key screens (e.g. "Buy
     ticket", "Publish event", "Check in") instead of an in-page floating button; keep an
     in-page button on web.
   - Tab navigation via `telegram-ui` `Tabbar` (Feed · My Tickets · Create · Profile).
3. **Feedback & platform affordances:** fire `hapticFeedback` on connect success, purchase
   success, and scan result; use `openLink`/`shareURL` for the shareable event teaser link;
   confirm destructive actions with the Telegram popup.
4. **Safe area & webview:** respect top/bottom insets; keep the camera/QR scanner
   webview-friendly (getUserMedia inside the TMA webview); keep bundle lean (code-split the
   scanner and host dashboard).

---

## 4. Auth: link Telegram identity ⇄ Solana wallet

Two independent trust anchors, combined into one session. Extends Iteration 1 §6.1 (SIWS).

**Frontend**
1. On launch, grab **raw** `initData` (`retrieveRawInitData()` / `useRawInitData`) and send
   it to the backend on every authenticated request (header `X-Telegram-Init-Data`).
2. Present the Phantom Connect modal (`@phantom/react-sdk`) with
   `providers: ["google", "apple", "phantom", "deeplink", "injected"]` — in Telegram the
   embedded/social + deeplink buttons are what users actually use. Theme it via `darkTheme`/
   theme params so it matches the shell.
3. Run the existing **SIWS** `signMessage` challenge to prove wallet control.

**Backend**
1. **Validate `initData`** with `@telegram-apps/init-data-node` `validate(raw, BOT_TOKEN)`
   (check expiry). Only then trust `telegramUser.id`. Reject on failure.
2. Verify the SIWS signature (Iteration 1) to bind the Solana `wallet`.
3. **Link records:** extend `User` with `telegramId` (unique, nullable) + optional
   `telegramUsername`/`telegramPhotoUrl`. First TMA login links the current wallet to the
   Telegram id; issue the session (JWT/cookie) representing **both** identities.
4. Edge cases to specify: same Telegram id logs in with a **different** wallet (offer to
   re-link vs. keep primary); wallet used both on web and in Telegram (single `User`, two
   auth paths); missing/expired `initData` (fall back to web SIWS-only session).

> Security: `initData` proves the Telegram human; SIWS proves the Solana signer. Never
> authenticate from the parsed client `user` object — always re-validate raw `initData`
> server-side per request (it can be stolen but still parse), and keep the 1-day expiry.

---

## 5. Data model delta (off-chain DB)

Additive only — no changes to Iteration 1 tables beyond `User`:

```
User  += telegramId(unique?, nullable), telegramUsername?, telegramPhotoUrl?,
         telegramLinkedAt?
```

Everything else (`Event`, `Order`, `Ticket`) is unchanged. Ownership truth stays on-chain.

---

## 6. Flow deltas vs. Iteration 1 (only what changes)

- **6.1 Auth:** now dual (initData + SIWS) and links Telegram↔wallet (see §4). Profile
  pre-fills display name/avatar from Telegram, still editable.
- **6.2 Create event:** unchanged logic; MainButton = "Publish", BackButton for the wizard,
  banner upload works inside the webview.
- **6.3 Buy ticket:** unchanged sale/transfer model (SOL payment → backend transfers an
  existing NFT; **no minting**; embedded wallets use `signAndSendTransaction`; idempotent
  orders + refund on failure). MainButton = "Buy ticket"; haptic on success.
- **6.4 Deep-linked event teaser:** support `t.me/<bot>/<app>?startapp=<eventId>` →
  `retrieveLaunchParams().startParam` routes straight to the event detail (public teaser),
  matching the "shareable link" flow from Iteration 1 §6.5. Share button uses `shareURL`.
- **6.5 Token-gated reveal:** unchanged (DAS ownership check gates exact time/location/
  participant list + shows the rotating ticket QR).
- **6.6 Check-in / scanner:** unchanged verification (rotating signed QR + DAS + single-use).
  Host scanner runs in the Telegram webview camera; scan results use haptics + telegram-ui
  result states (✅ / ⚠️ already · ❌ not a holder · ⌛ expired).

---

## 7. Screens (reskinned, same set as Iteration 1 §10)

Same screens, wrapped in the **#363 Telegram UI Kit** chrome (`@telegram-apps/telegram-ui`)
+ Telegram nav, styled to the #363 Figma spec (sizing, spacing, palette, typography,
states): Auth/Connect (+first-run profile) · Event feed · Event detail · Create/edit event ·
Host dashboard · My tickets (ticket card + rotating QR) · Scanner · Profile.

Component mapping (all from the #363 catalog):
- Shell/nav: `AppRoot`, `Tabbar`/`TabbarItem` (bottom nav), `FixedLayout` (sticky CTAs),
  Telegram Back/Main buttons.
- Lists & content: `List`/`Section`/`Cell`, `Card`, `Avatar`, `Badge`, `UsersStack`
  (participant list), `Spoiler` (gated content teaser), `Timeline` (event schedule),
  `Image`/`AspectRatio` (banner).
- Forms (create/edit event, profile): `Input`/`TextInput`, `Textarea`, `DatePicker`,
  `Select`, `Switch`, `Chip`, `FileInput` (banner upload), `Button`.
- Overlays & feedback: `Modal`/`Popover` (dialogs, wallet sheet), `Snackbar` (toasts),
  `Loader`/`Skeleton`/`Progress` (loading), `Placeholder` (empty/error), `Tooltip`.
- Typography: `Title`, `Text`, `Blockquote`, `Code`.

---

## 8. Bot & environment setup

1. **BotFather:** create a bot; `/newapp` (or `/setmenubutton`) to register the Mini App and
   point it at the hosted SPA URL (must be **HTTPS**). Set the Menu Button and a Privacy
   Policy URL. Note the **bot token** (backend secret).
2. **Hosting:** the SPA must be served over HTTPS at a stable public URL; the Phantom OAuth
   **redirect URL** must be allowlisted in the Phantom Portal and match the deployed origin.
3. **`.env` additions:**
   - Backend: `TELEGRAM_BOT_TOKEN` (validate initData), plus existing Iteration-1 vars
     (`RPC_URL`, `DAS_RPC_URL`, `TREASURY_SECRET` for treasury mode, `DATABASE_URL`,
     `SESSION_SECRET`).
   - Frontend: `VITE_PHANTOM_APP_ID`, `VITE_RPC_URL`, `VITE_API_BASE_URL` (unchanged),
     plus the public app URL for `startapp` link building.
4. **Local dev:** Telegram requires HTTPS — tunnel the dev server (e.g. an HTTPS tunnel) and
   register that URL with a **test** bot; use Telegram's test environment / Eruda for
   in-webview debugging.

---

## 9. Milestones (this iteration)

1. **T1 — Shell:** install `@telegram-apps/telegram-ui` + `@telegram-apps/sdk-react`; add
   the `platform/` adapter; boot sequence (init/ready/expand/theme); `AppRoot` wrap;
   BackButton + Tabbar wired; app still runs on plain web (web adapter no-ops).
2. **T2 — Wallet UI:** re-skin Connect with Phantom modal themed to Telegram; enable
   `deeplink`; MainButton as primary CTA on key screens; haptics.
3. **T3 — Dual auth:** raw `initData` sent per request; backend `@telegram-apps/init-data-node`
   validation; `User.telegramId` linking; profile pre-fill from Telegram.
4. **T4 — Deep links & polish:** `startapp` → event detail; `shareURL` teaser sharing;
   safe-area insets; camera/QR verified inside the webview; bundle split; QA on iOS +
   Android + desktop Telegram, plus the plain-web fallback.
5. **Stretch:** Telegram CloudStorage for lightweight prefs, Telegram popup confirmations,
   fullscreen mode, later TON Stars payments (out of scope now).

---

## 10. Definition of done

- Opening the bot's Mini App launches the app inside Telegram with native theme, working
  Back/Main buttons, safe areas, and haptics; no loading-spinner hang (`ready()` called).
- A user authenticates with a Solana embedded wallet **inside** Telegram (no extension), the
  backend validates `initData` server-side, and the `User` links `telegramId` ⇄ `wallet`.
- All Iteration-1 flows (feed, buy→**transfer** an existing NFT with **no minting**, My
  Tickets, rotating-QR check-in, host dashboard) work unchanged in the TMA.
- A shared `t.me/<bot>/<app>?startapp=<eventId>` link opens directly on that event's teaser.
- The **same build** still runs as a normal responsive web app (web adapter no-ops).
- UI uses `@telegram-apps/telegram-ui` chrome consistently; colors follow Telegram theme
  params; no clashing visual languages.

---

## Appendix — package install summary

```bash
# Frontend (in addition to Iteration 1 deps)
npm i @telegram-apps/telegram-ui @telegram-apps/sdk-react @phantom/react-sdk
# (import '@telegram-apps/telegram-ui/dist/styles.css' once, wrap app in <AppRoot>)

# Backend (in addition to Iteration 1 deps)
npm i @telegram-apps/init-data-node
```

All packages verified available and React 18 / current-Node compatible as of July 2026.
