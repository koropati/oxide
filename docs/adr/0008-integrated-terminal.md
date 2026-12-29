# ADR-0008: Terminal terintegrasi

- Status: **Accepted**
- Tanggal: 2026-12-29

## Konteks

User ingin terminal di dalam editor seperti VS Code (panel bawah, Ctrl+`). Terminal butuh dua hal:

- **pseudo-terminal** dari OS, supaya shell, `vim`, dan `less` berjalan seperti di terminal biasa;
- **parser escape sequence xterm** untuk warna, posisi kursor, layar alternatif, dan scrollback.

Target performa tetap berlaku: tidak ada proses yang hidup sebelum fitur dipakai, dan tidak ada render loop saat idle.

## Keputusan

- Crate adapter `verdigris-terminal`:
  - `portable-pty` 0.9 (dari WezTerm): openpty Unix dan ConPTY Windows, shell login user (`$SHELL` dari passwd, atau `%COMSPEC%`), `TERM=xterm-256color`.
  - `vt100` 0.18 (MSRV 1.85): layar, atribut, scrollback 1000 baris, mode aplikasi kursor, dan bracketed paste.
- Output dibaca di thread terpisah dan dikirim ke UI lewat channel (`Task::run`). Parser hanya dipegang thread UI, jadi tidak ada lock.
- **Encoding tombol** ada di crate, tanpa ketergantungan pada iced:
  - urutan xterm, termasuk modifier `1;5C`;
  - DECCKM (`ESC O A`);
  - Ctrl+huruf menjadi kode kontrol;
  - Alt menjadi prefiks ESC;
  - F1–F12.
- **UI** (`term_view.rs`):
  - satu `rich_text` per baris;
  - warna dari key tema VS Code (`terminal.background/foreground`, `terminalCursor.foreground`, `terminal.ansi*` dengan default dari `terminalColorRegistry.ts`), kubus 256 warna xterm, dan truecolor;
  - teks bold memakai warna terang (default VS Code `drawBoldTextInBrightColors`).
- **Ukuran:** grid baris × kolom dihitung dari ukuran area lewat `widget::sensor`, lalu `resize` PTY. Ukuran ikut berubah saat panel di-drag.
- **Fokus:** klik di terminal memfokuskannya; klik di editor mengembalikan fokus ke editor.
- **Routing keyboard saat terminal fokus:**
  - shortcut workbench yang di VS Code dikecualikan dari shell (`commandsToSkipShell`: Quick Open, Command Palette, toggle sidebar/panel/terminal, pindah view/tab) tetap berjalan;
  - Escape masuk ke shell kecuali ada popup;
  - Ctrl+Shift+V paste (bracketed bila diminta program);
  - roda mouse menggulir scrollback.
- **Lazy:** shell baru di-spawn saat terminal pertama kali dibuka. Saat shell keluar, layar terakhir tetap tampil, dan tombol berikutnya memulai shell baru.

## Dependensi baru

- `portable-pty` 0.9.0, beserta `filedescriptor`, `nix`, `serial2`, dan `winreg` khusus Windows.
- `vt100` 0.18.1, beserta `vte` dan `unicode-width`.

## Batasan (`// LIMIT:` / belum)

- Seleksi teks dan copy dari terminal belum ada. Ctrl+Shift+C belum berfungsi.
- Satu terminal saja: belum ada tab, split, atau profil shell.
- Mouse reporting (klik di `htop`) belum diteruskan.
- Karakter lebar (CJK) mengandalkan font monospace sistem untuk lebar dua sel.
- Di Windows, ConPTY tidak memberi EOF saat shell keluar sebelum master ditutup. Status "exited" mungkin baru terlihat setelah panel ditutup.
