# ADR-0002: Port filesystem sinkron, bukan async

- Status: **Accepted**
- Tanggal: 2026-12-27

## Konteks

Roadmap Fase 1 menyebut "file I/O async". Pilihan yang ada: port `FileSystem` dengan `async fn` (adapter memakai `tokio::fs`), atau port sinkron (adapter memakai `std::fs`) yang dijalankan presentation layer di luar UI thread.

Dokumentasi `tokio::fs` sendiri menyatakan bahwa kebanyakan OS tidak punya API filesystem asinkron, sehingga tokio menjalankan operasi file blocking biasa di threadpool `spawn_blocking`. Async untuk file tidak memberi konkurensi tambahan dibanding thread biasa.

## Keputusan

- `verdigris_application::FileSystem` adalah trait **sinkron**: `read(&Path) -> io::Result<Vec<u8>>` dan `write_atomic(&Path, &[u8]) -> io::Result<()>`.
- Use case `open`/`save` juga sinkron. Presentation (UI) memanggilnya dari background executor/thread miliknya, jadi UI thread tidak pernah menunggu disk.
- Adapter `verdigris-fs` hanya memakai `std`, tanpa tokio.
- `verdigris-application` boleh bergantung pada `thiserror` (crate murni) untuk `FileError`.

## Konsekuensi

- Tidak ada runtime async yang dimuat hanya untuk membuka file, sehingga RAM dan startup lebih kecil.
- Runtime async tetap akan dipakai di tempat yang benar-benar butuh IO non-blocking: proses LSP/DAP (stdio) dan HTTP streaming untuk AI. Port-port itu dirancang terpisah di fasenya.
- Bila suatu saat dibutuhkan port async (mis. filesystem remote via SSH), port itu ditambahkan sebagai trait baru, bukan dengan mengubah yang ini.

## Alternatif yang ditolak

- `async fn` di trait + `tokio::fs`: overhead runtime tanpa manfaat konkurensi untuk disk lokal.
