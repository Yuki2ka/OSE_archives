/* Fast, non-cryptographic content digests.
 *
 * These identify content *within one session* — matching a projected block to
 * its stored original, or detecting that a linked file changed on disk.  They
 * are never used as a security boundary and are never compared against digests
 * produced by the Python or Rust ports, so each implementation is free to pick
 * the fastest option its language offers.  In a browser that means a plain
 * arithmetic hash: `crypto.subtle` is async and cannot be called from the
 * synchronous parse/projection paths that need a digest.
 *
 * `digest64` runs two FNV-1a lanes with different offset bases and returns the
 * concatenated hex.  That is ~64 bits of output, which makes an accidental
 * collision between two block bodies in one document effectively impossible,
 * while staying a few ns per short string.
 */
(() => {
'use strict';

const PRIME = 0x01000193;

function fnv1a(text, seed = 0x811c9dc5) {
  const value = String(text);
  let h = seed;
  for (let i = 0; i < value.length; i++) {
    h ^= value.charCodeAt(i);
    h = Math.imul(h, PRIME);
  }
  return h >>> 0;
}

// `>>> 0` before formatting: a bare `^` yields a *signed* 32-bit int in JS, so
// a high bit set would otherwise render as "-1a2b3c4d" and break the fixed width.
function pad8(value) { return (value >>> 0).toString(16).padStart(8, '0'); }

/* 32-bit digest: enough to key messages inside a single parse. */
function digest32(text) { return pad8(fnv1a(text)); }

/* 64-bit digest: used where a false match would silently lose user content
 * (projection originals, linked-file change detection). */
function digest64(text) {
  const value = String(text);
  return pad8(fnv1a(value)) + pad8((fnv1a(value, 0x9dc5811c) ^ value.length) >>> 0);
}

/* Same digest over binary data, for image payloads. */
function digestBytes(bytes) {
  const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  let a = 0x811c9dc5;
  let b = 0x9dc5811c;
  for (let i = 0; i < view.length; i++) {
    a = Math.imul(a ^ view[i], PRIME);
    b = Math.imul(b ^ (view[i] + i), PRIME);
  }
  return pad8(a) + pad8((b ^ view.length) >>> 0);
}

window.Digest = { fnv1a, digest32, digest64, digestBytes };
})();
