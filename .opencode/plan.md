# Implementation Plan: Arena-backed per-request buffers for `http_1`

Replace the caller-provided global backing buffers (`global_buffer_request`,
`global_buffer_response`, `global_buffer_url` on `Server`; the two local buffers on
`Client`) with buffers that are **created per request from an `http_alloc::Arena`**
owned by `Server`/`Client` themselves.

This plan is self-contained: it captures the agreed design so it can be applied
top-to-bottom without additional context. Check items off as they are completed.

---

## Locked design decisions

1. **Per-request buffer recreation** — `Server`/`Client` do NOT own persistent
   buffers. Each `process()`/`request()`/`response()` call creates fresh buffers
   backed by the arena; they are dropped at the end of the request, so the arena
   recycles the same space via LIFO pops (footprint = largest single request).
   - Rationale: first growth of an empty Vec is always a fresh arena `allocate`
     (no copy); mid-request growths chain in place at the arena head because the
     sequential flow (parse request → join URL → write response) never interleaves
     other allocations. Steady state: zero growth, zero copies. Persistent buffers
     would instead orphan arena blocks on every growth (the arena never reclaims).
2. **Concrete `Arena`, no `Allocator` generics** — `Server`/`Client` are not
   generic over `A`. `Server::new(size: usize) -> Result<Self, std::io::Error>`
   creates `Arena::new(size)` internally (mirrors `Arena::new`'s error style).
   The earlier "Global as default allocator" requirement is superseded: the server
   path is Arena-only. `http_primitives::Buffer` stays generic over `A: Allocator`
   (primitives remain allocator-agnostic); the server path instantiates it with
   `&Arena`.
3. **`http_primitives::Buffer` becomes Vec-owning and growable** — required because
   a borrowed `&mut [u8]` view physically cannot grow mid-parse.
   `Buffer<'data, Mode>` (backing: `&'data mut [u8]`) → `Buffer<A: Allocator, Mode>`
   (backing: `Vec<u8, A>`). The `'data` lifetime disappears from all `http_1`
   types; a single `'buf` (request duration) remains.
4. **Allocation/drop order per request** — allocation: request (first parse
   growth) → url (lazy resize at join) → response (first write growth). Drops MUST
   run in reverse: response → url → request. `RequestHandle` fields are declared in
   that reverse order (auto-drop backstop), and `respond()` drops them explicitly
   in order before asserting.
5. **Runtime leak assertion** — new `Arena::is_empty()` (head returned to region
   start). At the end of `respond()`, after the ordered drops:
   `assert!(self.arena.is_empty())` — unconditional, house style. Any ordering
   regression leaks a block and panics on the very first request.
6. **Error mapping** — allocation failure (arena exhaustion) on the read side
   (growth) and on the URL resize → `Status::ContentTooLarge` (413). Replaces the
   current `is_full → ContentTooLarge` behavior. Write side: see 7. No new `Status`
   variant.
7. **Write side must grow** — an empty write buffer is an infinite loop in the
   current `BufWriter::write`/`append_to` (capacity 0 → partition-flush copies
   nothing → loop). `append_to` grows to fit each write (try_reserve → extend →
   copy); on growth failure mid-stream it falls back to partition-flush with the
   existing capacity (safe once capacity > 0). A first-ever write failing (arena
   already exhausted) surfaces as an `io::Error` (write_out returns `io::Result`;
   `respond` already logs it). No signature ripples.
8. **`clear()` = truncate** (`backing.clear()`, capacity retained) — no zero-fill
   sweep. The window invariant already makes stale reads impossible; resized
   regions are zeroed anyway. This is load-bearing for arena recycling (a
   reallocating clear would re-grow per request).
9. **Drop-clear impls removed** — `RequestHandle` (server), `RequestLine` and
   `ResponseInfo` (client): fresh per-request buffers cannot contain past data;
   `read_in`/`write_out` still clear at start. Update the docs that tout clearing.
10. **`itoa` → `lexical-core`** — `server/response.rs` formats `content_length`
    with `lexical_core::write(len, &mut [0u8; usize::FORMATTED_SIZE_DECIMAL])`
    (`lexical_core::FormattedSize` in scope). `lexical-core` is already a dependency;
    NO new crate is added. The digit buffer is a stack temporary (same role
    `itoa::Buffer` played).
11. **URL handling** — joined-result buffer: `Vec<u8, &Arena>`, created empty in
    `process()`, resized lazily at join time to a crate-private `URL_CAPACITY`
    const (4 KB, matching the current example). Resize failure → `ContentTooLarge`.
    The hidden `[0; 1024]` base backing in `Request::process` STAYS a stack array
    (TODO-marked WIP, not one of the three globals) — future cleanup when
    `http_url` gets the Allocator API.
12. **`Client` symmetric** — `Client::new(size) -> Result<Self, io::Error>` owning
    an `Arena`; per-call buffers; same leak-assertion pattern where the lifecycle
    end is explicit.
13. **Examples & docs use `Arena`** — `Server::new(96 * KB).unwrap()` style;
    all "stack-based"/"stack-allocated" phrasing reworded; `http_primitives`
    doctests use `Arena` too (http_alloc as dev-dependency).
14. **Feature wiring** (mirrors `http_headers`):
    - `http_primitives`: new `nightly = []` feature + `#![cfg_attr(feature = "nightly", feature(allocator_api))]` + cfg-switched `Vec`/`Allocator` imports; `allocator-api2` dependency.
    - `http_1`: `nightly = ["http_alloc/nightly", "http_primitives/nightly"]`; `allocator-api2` dependency (needed to spell `Vec<u8, &Arena>`); `http_alloc` becomes a REGULAR dependency (Server owns an Arena); same cfg_attr + cfg-switched Vec import in lib.rs.
    - The chain keeps `Arena`'s `Allocator` trait implementation consistent across crates in both modes.
15. **Growth policy** — crate-private floor constant (8 KB, from `http_primitives`
    `size::KB`); geometric doubling above the floor:
    `target = max(len + needed, capacity * 2, FLOOR)`; `try_reserve(target - len)`
    then `resize(target, 0)` (infallible after a successful reserve — the
    "try_reserve first, then write" pattern). Growth errors map to
    `ContentTooLarge` via `map_err(|_| …)` (the error type is never named, so
    `TryReserveError` vs `AllocError` drift between allocator-api2 and std nightly
    cannot bite). Bulk-reserve tuning is a future optimization.

### Verified API facts (checked 2026-12-07)

- `allocator-api2` 0.4: `Vec::try_reserve(&mut self, additional) -> Result<(), TryReserveError>`;
  `Vec::resize(&mut self, new_len, value) -> ()`; `Allocator::allocate -> Result<NonNull<[u8]>, AllocError>`
  (matches `http_alloc`'s arena impl, which compiles on both nightly and stable paths).
- `lexical-core` 1.0.6: `lexical_core::write(value, &mut buf)` returns the written
  slice; size buffers with `T::FORMATTED_SIZE_DECIMAL` (panics if too small — the
  const guarantees sufficiency).
- `ByteStream` (http_primitives) implements `Read + Write` — usable as the mock
  stream for server tests.
- `http_1` currently DOES NOT COMPILE: `server/response.rs` uses `itoa`, which is
  in no Cargo.toml. The lexical-core swap (item 10) is also the baseline fix.
- `http_headers`' clippy baseline has 19 pre-existing `visitor`-shadowed errors —
  unrelated to this work; capture per-crate baselines in Section 0.

### Key invariants (summary)

- Allocation order per request: **request → url → response**; drop order: **response → url → request**.
- After `respond()` (and client equivalents): `arena.is_empty() == true`.
- `window.start ≤ window.end ≤ backing.len()` after every buffer operation.
- `clear()` never reallocates.
- Allocation failure → `Status::ContentTooLarge` (read/url paths); write path → partition-flush fallback, then `io::Error` only if even that is impossible.

---

## Section 0 — Baseline

- [x] Create a working branch off `main` (suggested: `refactor/server-arena-buffers`; rename as preferred).
- [x] Record `cargo test`/`cargo clippy` baselines for `http_alloc`, `http_primitives` (both green; note any warnings).
- [x] Confirm `cargo check -p http_1` fails ONLY with the `itoa` E0433 (expected broken baseline).

Baseline notes (recorded on branch `refactor/http`):

- `http_alloc`: tests green (11 unit + 4 doc). Clippy: 4 warnings, all in `src/arena.rs` —
  `arena.rs:376` missing trailing `;`, plus three `undocumented_unsafe_blocks` warnings in
  the `validate` test module (lines 787/798/803, the `trust_me!` macro expansion sites).
  To be fixed at the end of Section 1.
- `http_primitives`: tests green (20 unit + 9 doc). Clippy: clean.
- `http_1`: `cargo check` fails ONLY with `error[E0433]: cannot find module or crate itoa`
  (expected broken baseline; fixed by the lexical-core swap in Section 3).
- Tooling: `kani` 0.67.0 and `cargo-bolero` 0.13.4 available for end-of-section validation.

## Section 1 — `http_alloc`: `Arena::is_empty` ✅ DONE

- [x] Add `pub fn is_empty(&self) -> bool` to `Arena` in `http_alloc/src/arena.rs`:
      `self.head.get().addr().get() == self.alloc.as_range().start`, with a doc
      comment ("no outstanding allocations remain / head back at its original position").
- [x] Unit tests: fresh arena is empty; after `allocate` → not empty; after LIFO
      `deallocate` → empty again; non-LIFO free → still not empty.
- [x] Gate: `cargo test -p http_alloc` and `--features nightly` pass; `cargo clippy -p http_alloc` clean vs baseline.

Section 1 notes:

- Beyond the planned bullets, fixed all four pre-existing `arena.rs` clippy warnings
  (missing `;` in `grow_zeroed`; three missing `// SAFETY:` comments in `alloc_grow_zeroed`).
- Fixed a PRE-EXISTING nightly doctest failure: the three `Arena` doc examples use
  `std::vec::Vec` with a custom allocator under `--features nightly`, which needs
  `#![feature(allocator_api)]` — absent in the doctest crate (`E0658`). Fix: hidden first line
  `# #![cfg_attr(feature = "nightly", feature(allocator_api))]` in each doctest — rustdoc hoists
  it, `cfg_attr` keeps it off the stable path (no `E0554` on stable rustc).
- `cargo bolero` CLI (workspace-wide build) is blocked by the pre-existing broken `http_1`
  baseline; the relevant bolero target `arena::validate::model` passes under `cargo test`
  (default + nightly). Re-run the CLI at the end of Section 3 once the workspace compiles.
- `http_alloc` has no kani harnesses.

## Section 2 — `http_primitives`: Vec-owning growable `Buffer` ✅ DONE

- [x] `Cargo.toml`: add `allocator-api2.workspace = true`; add `[features] nightly = []`.
      DEVIATION: no `http_alloc` dev-dependency — features cannot forward to dev-deps, so under
      `--features nightly` an `Arena` would implement the api2 `Allocator` trait while `Buffer`
      demands the std one. Doctests use a cfg-switched `Global` instead (keeps primitives
      allocator-agnostic; `http_1` examples still use `Arena` per the user's instruction).
- [x] `lib.rs`: `#![cfg_attr(feature = "nightly", feature(allocator_api))]`; cfg-switched imports
      (`std` vs `allocator_api2`) for `Vec`, `Allocator`, `Global` placed per-module
      (codebase pattern) rather than in lib.rs.
- [x] Rework `Buffer` (mem/buffer/mod.rs): `Buffer<A: Allocator, Mode>` owning `Vec<u8, A>`;
      aliases `BufferForReading<A>`/`BufferForWriting<A>`; `new(alloc)` (empty Vec);
      `pre_populate(contents: &[u8], alloc)` (DEVIATION: slice + allocator instead of a `Vec`
      — avoids cfg-split `Vec` construction in tests/doctests); `capacity()`/`len()`/`is_empty()`
      on the Vec; `is_full` removed (growth replaces it); `clear()` truncates + resets the
      window; private `grow(target_min)` with `GROWTH_FLOOR` (8 KB) + doubling + `try_reserve`
      → `resize` + `map_err(|_| ContentTooLarge)`; `AsRef`/`Index`/`Debug` kept.
- [x] `BufReader`: `'data` dropped; `BufReader<'buf, 'reader, R, A>`; `append_from` grows when
      full and returns `Result<usize, Status>`; `read` loop: growth failure → `ContentTooLarge`,
      io error → `Status::internal`, 0 bytes → `RequestTimetout`; window-bounds asserts kept.
- [x] `BufWriter`: `BufWriter<'buf, 'writer, W, A>`; `append_to` grows to fit per write, falling
      back to today's partition-flush on growth failure; capacity-0 + growth failure →
      `io::Error::other` (fixes the empty-buffer infinite loop); `flush` returns `io::Result`.
- [x] Doctests: all six rewritten for the new API with cfg-switched `Global` (see bullet 1
      deviation) + `#![cfg_attr(feature = "nightly", feature(allocator_api))]` hidden line
      (rustdoc hoists it; fixes nightly `E0658` the same way Section 1 did for `http_alloc`).
- [x] `invariants.rs`: harnesses reworked for the Vec-based buffer (`pre_populate` + `Global`);
      the read harness's `ContentTooLarge` expectation replaced by `RequestTimetout`-only
      (growth means chunk > initial capacity no longer fails).
- [x] Unit tests: `growth_beyond_floor_read`/`_write` (10 KB — exercises floor + doubling),
      `growth_failure_read_maps_content_too_large`/`_write_errors` (a `FailingAlloc` test
      allocator — DEVIATION from "tiny Arena": dev-dep `http_alloc` is incompatible under
      `nightly`), `clear_then_reuse`. ("clear retains capacity" is not observable through the
      public API — `capacity()` is len-based; retention is a Vec implementation detail.)
- [x] Gate: `cargo test -p http_primitives` (+ `--features nightly`) pass (25 unit + 9 doc each);
      clippy + `cargo doc` + fmt clean in both modes.

Section 2 notes:

- kani: proofs are run by the user on their own device — NOT run here (user instruction).
  For the record: `buf_read_harness` was attempted twice (5-minute limit, then a 20-minute
  budget) and failed with "CBMC appears to have run out of memory" (symbolic reasoning over
  `io::Error` repr + Vec heap + bolero generation). The bolero `check!` harnesses run bounded
  under `cargo test` and pass in both modes.
- SCOPE PULL-FORWARD: the `http_1` server example must be updated together with the Section 3
  server rewrite — `cargo test` builds examples, so leaving it on the old `Server::new` signature
  would keep `cargo test -p http_1` red. Section 5 keeps the client example, doc sweep, and the
  regression test.

## Section 3 — `http_1`: Cargo wiring + server ✅ DONE

- [x] `Cargo.toml`: `http_alloc.workspace = true` (regular dep), `allocator-api2.workspace = true`; `[features] nightly = ["http_alloc/nightly", "http_primitives/nightly"]`.
- [x] `lib.rs`: `#![cfg_attr(feature = "nightly", feature(allocator_api))]`; cfg-switched `Vec`
      import (per-module, codebase pattern); crate docs reworded ("arena-backed per-request
      buffers" replaces "stack-based allocations").
- [x] `server/mod.rs`:
  - [x] `pub struct Server { arena: Arena }`; `new(size: usize) -> Result<Self, std::io::Error>` via `Arena::new(size)?`.
  - [x] `process<'buf, 'stream, RW>(&'buf mut self, stream) -> RequestHandle<'buf, 'stream, RW>` — keeps `&mut self` (prevents two live handles interleaving arena allocations).
  - [x] `RequestHandle` fields declared in reverse allocation order: `buffer_response`, `buffer_url`, `buffer_request` (+ `arena: &Arena` for the assertion, + `stream`); buffers created empty over `&self.arena`.
  - [x] `respond`: parse → callback → **explicit ordered drops (response → url → request)** → `assert!(self.arena.is_empty(), …)` with a diagnostic message + `# Panics` docs.
  - [x] Remove the `Drop` impl; update `Debug` and docs (remove "# Drop" section; document per-request lifecycle, ordering requirement, and the assertion).
- [x] `server/request.rs`:
  - [x] `Request<'buf, 'arena, 'reader, R>` over `&'buf mut BufferForReading<&'arena Arena>` +
        `&'buf mut Vec<u8, &'arena Arena>` (url) + stream; `RequestInfo<'buf> { method: &'buf [u8], target: Url<'buf> }`.
        NOTE: the two-lifetime split is load-bearing — `'buf` is the short reborrow scoped to
        `respond` (the `RequestInfo` slices borrow handle-owned memory, which dies when the handle
        is consumed), `'arena` is the handle's arena lifetime carried inside the buffer types.
  - [x] `process()`: lazy URL resize to crate-private `URL_CAPACITY` (4 KB) via try_reserve+resize; failure → `ContentTooLarge`; keep the `[0; 1024]` stack base (item 11); join → `Url<'buf>`.
- [x] `server/response.rs`:
  - [x] `Response<'buf, 'arena, W>` (no `'data`); `send()` unchanged otherwise. Stream is passed
        as a reborrow (`&mut *self.stream`) in `respond` so buffer/stream lifetimes unify.
  - [x] Replace `itoa` with `lexical_core::write` (item 10) — this also fixes the broken baseline build.
- [x] Gate: `cargo check`/`cargo test -p http_1` (+ `--features nightly`) compile and pass; clippy/fmt clean vs baseline.

## Section 4 — `http_1`: client (symmetric) ✅ DONE

Sections 3+4 were implemented as ONE atomic migration: the client and server are coupled through
the new `Buffer` API — a half-migrated `http_1` cannot compile.

- [x] `client/mod.rs`: `Client { arena: Arena }`; `new(size) -> Result<Self, io::Error>`; `request()`/`response()` create per-call buffers over `&self.arena`.
- [x] `client/request.rs`: `Request`/`RequestLine` carry the per-call write buffer through the chain (moved, not borrowed); `send(mut self)` completes with the explicit drop + `arena.is_empty()` assertion (single buffer — order trivial); remove the `Drop` impl + update docs.
- [x] `client/response.rs`: `Response` owns the per-call read buffer; `process(mut self)` returns
      `ResponseInfo` which **owns** the buffer; `protocol()`/`status()` index on demand (no stored
      slices, no self-reference). DEVIATION: no `Option`-take `Drop` assertion — a single buffer
      has no ordering hazard, and `Option` would leak awkward `None` branches into the public
      `protocol()`/`status()` accessors; the buffer is reclaimed automatically on drop.
- [x] Gate: `cargo check`/`cargo test -p http_1` (+ nightly) pass; clippy/fmt clean.

Sections 3+4 notes:

- Found and migrated a previously-unnoticed integration test `http_1/tests/server.rs` (old API) —
  it exercises client → stream → server → response end-to-end and thereby validates the LIFO
  reclamation live (the `respond` `is_empty` assertion held). Added
  `#![allow(clippy::unwrap_used, clippy::expect_used)]` to match the examples' pattern.
- `Arena` is imported as `http_alloc::arena::Arena` — `http_alloc` has no crate-root re-export
  (unlike `http_primitives`).
- Fixed pre-existing `missing_docs` warnings surfaced now that `http_1` compiles for the first
  time (`content.rs`, `headers.rs`, `Response::with_content`).
- The server example update was pulled forward into this migration (Section 2 note): `cargo test`
  builds examples, so a stale example signature would keep the crate red.

## Section 5 — Examples, docs, regression tests ✅ DONE

- [x] `examples/server.rs`: replace the three `vec![0; …]` buffers with `Server::new(96 * KB).unwrap()`; remove now-unused imports; rest of the example unchanged. (Done in the Sections 3+4 migration — pull-forward.)
- [x] `examples/client.rs`: `Client::new(96 * KB).unwrap()`. (Same pull-forward.)
- [x] Doc sweep: crate/module docs rewritten during the migration (per-request lifecycle,
      reverse-drop-order requirement, and the `is_empty` assertion documented; "spawn across
      threads" note reworded to per-thread `Server` ownership); grep-verified no stale
      "stack-based"/"stack-allocated" phrasing or old buffer names remain anywhere in `http_1`.
      (`Arena` is created internally by `Server::new`/`Client::new`, so examples/docs show the
      `size` knob rather than an explicit `Arena`.)
- [x] Regression test in `http_1`: `server_reclaims_arena_across_requests` in `tests/server.rs`
      — 100 client-driven request cycles against a 32 KB server arena; the in-`respond`
      `is_empty` assertion catches any drop-order regression on the first offending cycle.
- [x] Gate: `cargo build --examples -p http_1` and `cargo test -p http_1` (+ nightly) pass;
      clippy/doc/fmt clean for `http_1` in both modes.

## Section 6 — Full verification & wrap-up ✅ DONE

- [x] `cargo test` for `http_alloc`, `http_primitives`, `http_1` — each on default AND `nightly` features. Also a full `cargo test --workspace` sweep: all green (http_alloc 13+4, http_primitives 25+9, http_1 2+1, http_headers 69, http_url 109, macro crates).
- [x] `cargo clippy --all-targets` diff vs Section 0 baselines — zero NEW diagnostics: `http_alloc`, `http_primitives`, `http_1` are completely clean in both modes; only the pre-existing `http_headers` set (19 `visitor`-shadow errors + warnings, out of scope) and the `http_url` `todo` warning remain.
- [x] `cargo fmt --all -- --check` clean.
- [x] Smoke-run `examples/server.rs` against `curl`: `GET /` → 200, `GET /echo/hello` → 200 with `Content-Length: 5` and body `hello` (lexical-core formatting confirmed), `GET /nope` → 404; server logs show all three served with no `is_empty` assertion panic.
- [x] Committed (Conventional Commits) and pushed per section.

Section 6 notes:

- `cargo bolero test mem::buffer::read::validate::buf_read_harness` exceeded the 5-minute
  limit with no output (same failure mode as kani); SKIPPED per the time-limit rule. The bounded
  `bolero::check!` harnesses pass under `cargo test` in every section. kani proofs and extended
  bolero fuzzing are run by the user on their own device.
- Observation (pre-existing, not touched): the echo response renders `Content-Type:  text/plain`
  with a double space — `headers::CONTENT_TYPE` (`"Content-Type: "`) plus `content::TEXT_PLAIN`
  (`" text/plain"`, leading space). Cosmetic; left as-is.

---

## Out of scope (future work, noted only)

- `[0; 1024]` URL base → proper backing once `http_url` gets an Allocator API.
- Bulk-reserve tuning of the growth policy.
- Porting `http_url` (`Url::new`/`join` taking `&mut [u8]`) to the Allocator API.
- `http_headers` integration into the request pipeline (separate effort).
