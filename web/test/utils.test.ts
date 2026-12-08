import { test } from "node:test";
import assert from "node:assert/strict";
import { lamportsToSol, solToLamports } from "../src/lib/utils.ts";

test("solToLamports parses decimal SOL exactly (no float rounding)", () => {
  assert.equal(solToLamports("0"), 0n);
  assert.equal(solToLamports("1"), 1_000_000_000n);
  assert.equal(solToLamports("0.1"), 100_000_000n);
  assert.equal(solToLamports(" 1,5 "), 1_500_000_000n);
  assert.equal(solToLamports("0.000000001"), 1n);
  assert.equal(solToLamports("12."), 12_000_000_000n);
  assert.equal(solToLamports("18446744073.709551615"), 0xffff_ffff_ffff_ffffn);
  for (const bad of ["", "-1", "1e3", "0.0000000001", "abc", "1.2.3"]) {
    assert.throws(() => solToLamports(bad), /SOL amount/, bad);
  }
});

test("lamportsToSol accepts number and bigint", () => {
  assert.equal(lamportsToSol(0), "Free");
  assert.equal(lamportsToSol(0n), "Free");
  assert.match(lamportsToSol(1_500_000_000n), /^1[.,]5 SOL$/);
});
