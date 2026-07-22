import { Keypair } from "@solana/web3.js";
import nacl from "tweetnacl";
import bs58 from "bs58";

const API = "http://localhost:8787";
async function api(method: string, route: string, body?: unknown, token?: string) {
  const res = await fetch(API + route, {
    method,
    headers: {
      "content-type": "application/json",
      ...(token ? { authorization: "Bearer " + token } : {}),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  return { status: res.status, json: (await res.json().catch(() => null)) as any };
}

const kp = Keypair.generate();
const wallet = kp.publicKey.toBase58();

const n = await api("POST", "/auth/nonce", { wallet });
console.log("nonce:", n.status, n.json.message.split("\n")[0]);
const sig = bs58.encode(nacl.sign.detached(new TextEncoder().encode(n.json.message), kp.secretKey));
const v = await api("POST", "/auth/verify", { wallet, nonce: n.json.nonce, issuedAt: n.json.issuedAt, signature: sig });
console.log("verify:", v.status, "isNewUser:", v.json.isNewUser);
const token = v.json.token;

const replay = await api("POST", "/auth/verify", { wallet, nonce: n.json.nonce, issuedAt: n.json.issuedAt, signature: sig });
console.log("nonce replay rejected:", replay.status === 400);

const n2 = await api("POST", "/auth/nonce", { wallet });
const evil = Keypair.generate();
const badSig = bs58.encode(nacl.sign.detached(new TextEncoder().encode(n2.json.message), evil.secretKey));
const bad = await api("POST", "/auth/verify", { wallet, nonce: n2.json.nonce, issuedAt: n2.json.issuedAt, signature: badSig });
console.log("forged signature rejected:", bad.status === 400);

const me = await api("PATCH", "/me", { displayName: "Local Smoke", bio: "hi" }, token);
console.log("profile saved:", me.json.user.displayName === "Local Smoke");
const unauth = await api("GET", "/me");
console.log("auth required on /me:", unauth.status === 401);

const evt = await api(
  "POST",
  "/events",
  {
    title: "X",
    description: "",
    startAt: new Date(Date.now() + 864e5).toISOString(),
    durationMinutes: 60,
    locationName: "A",
    locationAddress: "B",
    priceLamports: 0,
    collectionAddress: Keypair.generate().publicKey.toBase58(),
  },
  token,
);
console.log("fake collection rejected:", evt.status === 400, "-", evt.json?.message?.slice(0, 70));

const feed = await api("GET", "/events");
console.log("feed ok:", feed.status === 200, "events:", feed.json.events.length);
console.log("ALL LOCAL CHECKS DONE");
