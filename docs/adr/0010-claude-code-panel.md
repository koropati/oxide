# ADR-0010: Panel Claude Code

- Status: **Accepted**
- Tanggal: 2026-12-29

## Konteks

User ingin Claude Code tampil seperti di ekstensi VS Code: percakapan, kartu tool, pertanyaan izin, serta kotak input dengan mode, model, dan file aktif. Ekstensi itu sendiri adalah ekstensi JavaScript dengan webview yang butuh extension host VS Code (ADR-0008). Namun ekstensi tersebut menjalankan CLI `claude` dalam mode headless, dan protokol itu bisa dipakai langsung.

## Keputusan

### Protokol

Protokol diambil dari kode ekstensi yang terpasang (`extension.js`, `processControlRequest`), lalu dikonfirmasi ke CLI 2.1.354.

- **Proses:** `claude -p --output-format stream-json --input-format stream-json --verbose --permission-prompt-tool stdio --permission-mode <mode> [--model <alias>] [--resume=<id>]`, satu proses per sesi, dijalankan di root workspace.
- **Masuk (stdin):**
  - pesan user: `{"type":"user","message":{"role":"user","content":[blok teks]}}`;
  - `control_request` dengan `interrupt` atau `set_permission_mode`;
  - jawaban izin: `control_response` sukses, berisi `{behavior: "allow", updatedInput, toolUseID[, updatedPermissions]}` atau `{behavior: "deny", message}`.
- **Keluar (stdout):**
  - `system/init` (session_id, model, permissionMode);
  - `assistant` (text, thinking, tool_use);
  - `user` (tool_result);
  - `result` (biaya, durasi);
  - `control_request` `can_use_tool` dan `control_cancel_request`.
  - Pesan subagent (`parent_tool_use_id` terisi) disembunyikan.
- **Konteks editor** dikirim seperti ekstensi VS Code: blok `<ide_opened_file>` dan `<ide_selection>` sebelum teks prompt.
- **Riwayat:** `~/.claude/projects/<path dengan karakter non-alfanumerik menjadi '-'>/<id>.jsonl`. Judul diambil dari `ai-title`, atau dari prompt pertama. Saat sesi dipilih, transkripnya ditampilkan ulang, lalu pesan berikutnya melanjutkan dengan `--resume`.

### Kode

- **`verdigris-ai::claude_code`:** `Session` (spawn, `send`, `allow`, `deny`, `interrupt`, `set_mode`; di-kill saat di-drop), `parse` untuk satu baris stdout, `tool_summary` ("Read src/main.rs"), `list_sessions`, dan `load_transcript`.
- **`claude_view.rs`:** reducer `Panel::apply`, yaitu fungsi murni yang diuji. Tampilannya mengikuti ekstensi:
  - header: ikon Claude, judul sesi, tombol terminal, riwayat, dan sesi baru;
  - kartu prompt dengan chip file;
  - jawaban Markdown;
  - baris tool dengan titik status (abu-abu menunggu, hijau sukses, merah error); diklik untuk melihat 40 baris output;
  - kartu izin: Yes / Yes, don't ask again / No;
  - "Working…" selama giliran berjalan;
  - kotak input: mode (Ask before edits / Edit automatically / Plan mode), model (Default/Opus/Sonnet/Haiku/Fable), chip file yang bisa dimatikan, kirim/Stop.
- **Lazy:** proses baru dijalankan saat pesan pertama dikirim. Mengganti model menghentikan proses, dan pesan berikutnya melanjutkan sesi yang sama dengan model baru.
- **Mode terminal** (CLI interaktif di terminal, ADR-0008) tetap tersedia lewat tombol di header.

## Keamanan

- Tidak ada izin yang diberikan secara diam-diam. Mode default "Ask before edits" meneruskan setiap pertanyaan `can_use_tool` ke kartu izin.
- "Yes, don't ask again" hanya mengirim saran yang diberikan CLI sendiri (`permission_suggestions`, misalnya `setMode acceptEdits` untuk sesi ini).
- Verdigris tidak menyimpan kredensial. CLI memakai login Claude Code milik user.

## Batasan

- Teks muncul per blok, belum per token (`--include-partial-messages` belum dipakai).
- Tidak ada tampilan diff Edit di editor dan tidak ada server MCP IDE.
- Belum ada lampiran gambar, perintah slash dengan pelengkap, maupun daftar to-do.
