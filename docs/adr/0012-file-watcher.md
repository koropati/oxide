# ADR-0012: File watcher

- Status: **Accepted**
- Tanggal: 2026-12-29

## Konteks

File yang diubah di luar editor tidak muncul di Verdigris. Contohnya perubahan oleh Claude Code, `git checkout`, formatter, atau editor lain. Akibatnya:

- tab yang terbuka tetap menampilkan teks lama, dan save berikutnya menimpa perubahan dari luar;
- Explorer baru diperbarui saat folder ditutup lalu dibuka lagi;
- status Git dan quick diff baru diperbarui saat ada aksi Git di aplikasi.

## Keputusan

- **`notify` 8.2.2** di crate adapter `verdigris-fs`, dengan backend native: inotify (Linux), FSEvents (macOS), ReadDirectoryChangesW (Windows). Versi 9.x butuh Rust 1.91, sedangkan MSRV workspace 1.88.
- **Hanya folder yang terlihat, tidak rekursif** (`DirWatcher::watch_dirs`):
  - folder yang terbuka di Explorer, termasuk root;
  - folder tempat file yang terbuka berada;
  - `.git` (HEAD, index) bila workspace adalah repo Git.

  Dengan begitu `target/`, `node_modules/`, dan `.git/objects` tidak menambah watch atau event selama tidak dibuka. Biaya build besar tidak sampai ke UI, dan batas `max_user_watches` tidak tersentuh.

  Daftar folder dihitung ulang setelah setiap update UI. Watch hanya ditambah atau dicabut bila daftarnya berubah.
- **Debounce 100 ms** di thread watcher. Satu save (file sementara lalu di-rename) atau `git checkout` menjadi satu batch path, dan UI hanya bangun sekali per batch.
- **Reaksi per batch** (`Workspace::reload` di layer application):
  - **Tab tanpa perubahan yang belum disimpan** mengikuti isi disk. Perubahannya diterapkan sebagai satu edit minimal (bagian awal dan akhir yang sama tidak disentuh), jadi kursor di luar bagian yang berubah tidak bergeser, dan reload bisa di-undo.
  - **Tab dengan perubahan yang belum disimpan** dibiarkan, dan user diberi tahu lewat status bar.
  - **Save milik Verdigris sendiri** juga memicu event. Isinya sama dengan tab, jadi tidak terjadi apa-apa.
  - **Explorer** membaca ulang folder induk dari path yang berubah, dan menutup folder yang sudah hilang.
  - **Daftar file Quick Open** dimuat ulang bila ada file yang muncul atau hilang.
  - **Status Git** di-refresh, termasuk quick diff lewat `git_gen`. `git status` berjalan dengan `GIT_OPTIONAL_LOCKS=0`, jadi tidak menulis index dan tidak memicu event baru. File `*.lock` di `.git` diabaikan.

## Batasan

- **Konflik saat save:** sudah ditangani. Setiap tab menyimpan fingerprint isi disk yang terakhir dibaca atau ditulis. Save yang menemukan isi lain di disk ditolak (`FileError::Conflict`), lalu editor menampilkan bar **Compare / Overwrite / Revert** seperti VS Code.
- **File yang dihapus** hanya dilaporkan di status bar. Tab tidak ditandai "(deleted)".
- **Hanya `.git` di root workspace** yang dipantau, bukan repo di atasnya.
- **Reload** tidak mengubah line ending maupun BOM tab.
- **Tanda `.gitignore`** pada folder yang tidak berubah baru diperbarui saat folder itu dibaca ulang.
