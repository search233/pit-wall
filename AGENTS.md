# F1 Pit Wall — Agent Engineering Guidelines

## 1. Project Architecture
- **Monorepo**: Rust Workspace (`backend/`) + React/TypeScript/Vite (`frontend/`).
- **Backend**: Rust, Tokio, Axum, Serde, `flate2` (raw deflate), `zstd`, `ts-rs`.
- **Frontend**: React 19, TypeScript, Vite, Tailwind CSS, Zustand, `uPlot` (telemetry), native `Canvas 2D` (track map).
- **Shared Types**: All WebSocket/REST DTOs in Rust MUST derive `ts_rs::TS` and export to `frontend/src/types/generated/`. Never hand-write duplicate TS interfaces for backend DTOs.

## 2. Hard Engineering Rules
- **No Panics on Untrusted Data**: Never use `.unwrap()` or `.expect()` when parsing network frames, JSON patches, or zlib streams. Always return `Result` or handle gracefully with structured logging (`tracing`).
- **F1 Protocol Quirks**:
  - F1 SignalR arrays (e.g., `Sectors`, `Segments`) frequently arrive as JSON Objects with stringified integer keys (`{"0": {...}, "2": {...}}`). Always perform recursive `serde_json::Value` deep-merging before mapping to strongly typed structs.
  - `CarData.z` and `Position.z` are Base64-encoded **Raw Deflate** (no zlib header). Use `flate2::read::DeflateDecoder`.
- **Anti-Spoiler Buffer**: Never implement delay via `tokio::time::sleep`. Always use a shared timestamped ring buffer (`Arc<RwLock<VecDeque<TimestampedFrame>>>`) with binary-search cursor lookup per WebSocket client.

## 3. Mandatory Verification Gate (TDD Loop)
Before declaring ANY task or milestone complete, you MUST run and pass all relevant checks without warnings:
- Backend:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
- Frontend:
  - `npm run typecheck` (`tsc --noEmit`)
  - `npm run build`

If any check fails, diagnose and fix the root cause autonomously until everything is green.