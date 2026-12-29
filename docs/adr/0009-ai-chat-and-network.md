# ADR-0009: AI Chat dan akses jaringan

- Status: **Accepted**
- Tanggal: 2026-12-29

## Konteks

Fase 4 (sidebar AI Agent) dimulai dengan chat: pertanyaan tentang kode, file aktif sebagai konteks, dan jawaban yang di-stream. Ini juga pertama kalinya Verdigris membuka koneksi jaringan. Browser Open VSX (ADR-0007) memakai klien HTTP yang sama.

## Keputusan

- **Port `LlmProvider`** di `verdigris-application` (`assistant.rs`). Isinya tanpa IO:
  - `chat(system, messages, on_text) -> Finish`, dengan `Finish` = Complete, Cancelled, Truncated, atau Refused;
  - `LlmError` yang membedakan konfigurasi, HTTP, error di dalam stream, jaringan, dan protokol;
  - penyusun system prompt: file aktif (seluruhnya sampai 60.000 karakter, atau potongan berisi baris utuh di sekitar kursor) dan seleksi (sampai 20.000 karakter).
- **Crate adapter `verdigris-ai`**:
  - **Anthropic Messages API**:
    - SSE `content_block_delta`/`text_delta`;
    - model default `claude-opus-5-5`;
    - `output_config.effort` diset eksplisit (default `medium`, bisa diubah lewat settings);
    - tanpa parameter `thinking`, karena Opus 5.5 selalu berpikir;
    - `fallbacks: "default"` dengan beta `server-side-fallback-2026-07-01`, sehingga request yang ditolak classifier keamanan dijalankan ulang di model yang direkomendasikan Anthropic, bukan langsung gagal.
  - **OpenAI-compatible** `/chat/completions`: OpenAI, OpenRouter, Ollama, LM Studio, vLLM. Server lokal tidak butuh key.
- **Konfigurasi `settings.json`:**
  - `verdigris.ai.provider` (`anthropic` atau `openai`), `verdigris.ai.model`, `verdigris.ai.baseUrl`, `verdigris.ai.apiKeyEnv`, `verdigris.ai.effort`.
  - API key **hanya dibaca dari environment** (`ANTHROPIC_API_KEY` / `OPENAI_API_KEY`, atau nama lain lewat `apiKeyEnv`). Key tidak pernah ditulis ke file atau log.
- **UI:**
  - View Chat di activity bar (Ctrl+Alt+I).
  - Jawaban di-stream dari thread worker; tombol Stop menghentikan stream di potongan berikutnya.
  - Jawaban dipecah per fence kode (blok kode diberi border, bukan fill, supaya scroll di renderer CPU tetap murah).
  - Chip konteks menunjukkan file yang ikut dikirim, dan bisa dimatikan.
  - Bila gagal sebelum ada jawaban, pertanyaan dikembalikan ke kotak input.
- **HTTP:**
  - `ureq` 3 (blocking, tanpa tokio) dengan rustls dan backend default-nya **aws-lc-rs**. Provider ring di rustls 0.23.48+ deprecated karena tidak mendukung key exchange post-quantum (X25519MLKEM768), sedangkan kode pengguna yang dikirim layak dilindungi dari pola "rekam sekarang, dekripsi nanti".
  - Root store Mozilla (webpki-roots), tanpa gzip.
  - Timeout connect 20 detik dan respons pertama 10 menit, karena model bisa berpikir lama sebelum token pertama.
- **Lazy:** tidak ada koneksi, thread, atau klien sebelum user mengirim pertanyaan.

## Privasi

Yang dikirim hanyalah pertanyaan, riwayat percakapan, dan file aktif beserta seleksinya. Itu pun hanya saat user menekan kirim, dan chip-nya terlihat. Tidak ada telemetri.

## Dependensi baru

- `ureq` 3.6, `rustls` 0.23, `aws-lc-rs` 1.20 (dengan `aws-lc-sys`, kode C yang di-build dengan `cc`; di mesin dev ini sekitar 8 detik), dan `webpki-roots`.
- Build Windows dan macOS-nya diverifikasi oleh workflow rilis 3-OS.

## Batasan

- Belum ada tool calling (baca/tulis file, terminal), diff preview yang bisa di-apply, ACP, maupun riwayat chat yang tersimpan. Semuanya tetap di Fase 4.
- Markdown hanya dipecah per blok kode. Inline formatting tampil apa adanya.
- Stop baru berlaku di potongan stream berikutnya; request yang belum mengirim apa pun tetap berjalan sampai jawaban pertama atau timeout.
