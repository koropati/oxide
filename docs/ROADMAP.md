# Verdigris Roadmap

Setiap fase dikerjakan vertikal (end-to-end dan teruji). Sebuah fase hanya ditutup bila `cargo fmt --check`, `cargo clippy -D warnings`, dan `cargo test --workspace` bersih serta kriteria keluarnya terpenuhi.
Legenda: ✅ selesai · ⏳ berikutnya · ☐ belum

## Fase 0 — Workspace & skeleton Clean Architecture

- ✅ Cargo workspace (`crates/*`), lint workspace (`unwrap`/`expect`/`panic` deny, `unsafe` forbid)
- ✅ `verdigris-domain`: `Buffer` (ropey), `Edit`/`Transaction` atomik + inverse, `Selection`/`Selections` multi-cursor, `Document` dengan undo/redo
- ✅ `verdigris-application`: `Command` + `execute()` (insert, backspace, delete, move ±extend, set/add cursor, undo, redo)
- ✅ ADR-0001 pilihan framework UI
- ✅ `verdigris-cli`: headless runner `verdigris-cli <file> <script>` (format skrip: `verdigris-cli` tanpa argumen), dengan integration test yang menjalankan binary sungguhan
- ✅ CI matrix GitHub Actions (`.github/workflows/ci.yml`): Linux, Windows, macOS + MSRV 1.88, hijau di run pertama

**Keluar bila**: CLI headless lulus integration test di ketiga OS lewat CI.

## Fase 1 — Core text engine & file I/O

- ✅ (dimajukan ke Fase 0) rope buffer, undo/redo, multi-cursor
- ✅ Navigasi baris/kolom (up/down dengan kolom "sticky" per cursor), word movement & hapus per kata, smart Home/End, select all/line, CLI `goto <line>:<col>`. Line break = `\n`/`\r\n`/`\r` persis LSP (ropey `cr_lines`, tanpa `unicode_lines`)
- ✅ Grapheme cluster (`unicode-segmentation`, ADR-0003) menggantikan langkah per-char: emoji, bendera, tanda diakritik, dan `\r\n` bergerak/terhapus sebagai satu unit; batas kata mengikuti `wordSeparators` VS Code
- ✅ Undo grouping: ketikan (`Command::Type`) dan backspace/delete berurutan jadi satu langkah undo sampai cursor bergerak atau ada edit lain; paste (`InsertText`) dan hapus seleksi selalu langkah sendiri
- ✅ Port `FileSystem` di application + adapter `verdigris-fs` (sinkron, dijalankan di luar UI thread; lihat ADR-0002): buka/simpan UTF-8 ± BOM, deteksi line ending + `InsertNewline`, save atomik (temp + fsync + rename, symlink diikuti, permission dipertahankan, file read-only ditolak), CLI `save`
- ☐ Encoding non-UTF-8 (UTF-16, legacy) via `encoding_rs`: saat ini ditolak dengan error, bukan dirusak
- ✅ Project tree: `list_dir` lazy satu level per folder, urut folder dulu lalu nama (case-insensitive); entri gitignore (`.gitignore`, `.ignore`, `.git/info/exclude`, global excludes via crate `ignore`) tetap tampil dengan tanda `ignored` seperti VS Code; `.git`/`.svn`/`.hg`/`.jj`/`.DS_Store`/`Thumbs.db` disembunyikan (default `files.exclude` VS Code); CLI `tree <dir> [depth]`
- ✅ File watcher (`notify`): dipindah ke Fase 2 dan selesai di sana (ADR-0012)
- ✅ Benchmark criterion: buka/simpan/edit file 100 MB, 10k cursor, plus puncak RSS CLI ([hasil](benchmarks/fase-1.md)); menemukan dan memperbaiki pemetaan cursor O(n²) (140 ms → 2,6 ms untuk 10k cursor)
- ☐ Streaming baca/tulis untuk file sangat besar (puncak memori saat ini ~2× ukuran file)

**Keluar bila**: buka/edit/simpan file 100 MB lewat CLI tanpa memblok; benchmark tercatat. ✅ Tercapai (0,27 s total), lihat [benchmarks/fase-1.md](benchmarks/fase-1.md).

## Fase 2 — UI lintas platform

- ✅ Spike gpui (`verdigris-ui`): jalan di 3 OS dan diukur (workflow `ui-metrics`, hasil di ADR-0001). Gerbang belum lulus di Linux laptop hybrid (GPU diskrit dibangunkan, ~2 s / 150 MiB)
- ✅ Spike pembanding iced + `tiny-skia` (renderer CPU); ADR-0001 **Accepted: iced**, startup 54–63 ms, RAM idle 27 MiB, tanpa driver GPU. Spike gpui dihapus
- ☐ Renderer wgpu opsional (`ICED_BACKEND=wgpu`) untuk layar 4K/Retina, setelah diukur di perangkat fisik
- ⏳ `verdigris-ui` (iced): ✅ window, editor view tervirtualisasi, cursor & selection, scroll mengikuti cursor; ✅ clipboard (copy/cut baris penuh tanpa seleksi, paste sebagai satu langkah undo); ☐ mouse (klik, drag, Alt+klik), IME, buka/simpan di background
- ✅ Workbench: menu bar (File/Edit/View/Help), explorer (tree lazy, gitignore diredupkan), tab dengan penanda belum-disimpan dan proteksi tutup, toggle sidebar (Ctrl+B) dan panel Output (Ctrl+J), status bar; RAM idle 30 MiB, frame pertama ~75 ms
- ✅ Tampilan VS Code Dark Modern (warna dari source VS Code, ikon Codicons): title bar dengan menu dan command center, activity bar, Explorer, tab, breadcrumbs, highlight baris aktif, panel, status bar (Ln/Col, indentasi, encoding, EOL, bahasa)
- ✅ Quick Open (Ctrl+P), Command Palette (Ctrl+Shift+P / F1, `>` di Quick Open), Search di seluruh workspace (Ctrl+Shift+F, di background, hasil bisa diklik)
- ✅ Daftar file workspace (Quick Open, Search) melewati `node_modules` dan `bower_components` walau tanpa `.gitignore` (bawaan `search.exclude` VS Code), dan di atas batas 20.000 file menyimpan file paling dangkal dulu (file di folder akar tidak lagi hilang di proyek besar); ☐ `search.exclude`/`files.exclude` dari settings
- ✅ Mouse di editor: klik, drag untuk seleksi, Shift+klik, Alt+klik (multi-cursor); lebar karakter diukur dari font sistem
- ✅ Double-click pilih kata; Replace All di Search (buffer untuk file terbuka sebagai satu langkah undo, save atomik untuk lainnya, konfirmasi dua klik); Save As (Ctrl+Shift+S, prompt path di aplikasi, konfirmasi sebelum menimpa)
- ✅ Layout bisa diatur: sidebar, panel, dan Timeline di-resize dengan drag tepinya (kursor resize, ukuran minimum seperti VS Code); posisi sidebar kiri/kanan (View: Toggle Primary Side Bar Position); menu terbuka saat mouse ditekan dan berpindah dengan klik atau hover; Quick Open tidak lagi berkedip (shadow tiny-skia digambar tanpa clip damage)
- ✅ Kontrol layout di title bar seperti VS Code (Customize Layout, toggle primary/secondary side bar dan panel, dengan tooltip), secondary side bar (Ctrl+Alt+B) berisi Chat dan Claude Code, toggle status bar
- ✅ Title bar kustom seperti VS Code (Linux/Windows): tanpa dekorasi sistem, tombol minimize/maximize/close sendiri, drag dan double-click maximize, resize dari tepi dan sudut; macOS memakai traffic lights di atas title bar transparan
- ✅ Split editor seperti VS Code: Split Editor Right (Ctrl+\\) dan Down (Alt pada tombol split), sampai 4 group dengan tab, scroll, dan breadcrumb sendiri; file yang sama di dua group berbagi satu dokumen; Ctrl+1–4 pindah group; group kosong tertutup
- ✅ Dasar-dasar mengedit seperti VS Code:
  - **Find/Replace** di file aktif (Ctrl+F / Ctrl+H, F3, Match Case, Whole Word, Replace All sebagai satu langkah undo, hasil disorot di editor);
  - **Go to Line** (Ctrl+G, `:` di Quick Open);
  - **perintah baris:** toggle comment per bahasa (Ctrl+/), pindah/duplikat/hapus baris (Alt+↑/↓, Shift+Alt+↑/↓, Ctrl+Shift+K), indent/outdent (Tab/Shift+Tab);
  - **auto-close** bracket dan tanda kutip;
  - **Ctrl+D / Ctrl+Shift+L;**
  - menu Selection
- ✅ Bracket dan kemunculan seperti VS Code:
  - **bracket match:** pasangan bracket di samping kursor disorot (kotak dan latar `editorBracketMatch`);
  - **Go to Bracket** (Ctrl+Shift+\\): ke pasangannya, atau ke bracket penutup blok bila kursor tidak di samping bracket;
  - **highlight kemunculan:** kata di kursor (`editor.wordHighlightBackground`, kata utuh) dan teks yang diseleksi (`editor.selectionHighlightBackground`), dihitung hanya untuk baris yang terlihat
- ✅ `editor.lineNumbers` (on/off/relative/interval; relative menampilkan nomor asli di baris kursor) dan `editor.renderWhitespace` (none/boundary/selection/trailing/all, default `selection` seperti VS Code; spasi `·`, tab `→`, warna `editorWhitespace.foreground`); klik dan posisi caret mengikuti lebar gutter
- ✅ Perintah multi-cursor dan baris VS Code: Add Cursor Above/Below (Linux Shift+Alt+↑/↓, Windows Ctrl+Alt+↑/↓, macOS Cmd+Opt+↑/↓; Copy Line di Linux jadi Ctrl+Shift+Alt+↑/↓ seperti VS Code), Add Cursors to Line Ends (Shift+Alt+I), Insert Line Below/Above (Ctrl+Enter / Ctrl+Shift+Enter, indentasi ikut), Transform to Uppercase/Lowercase/Title Case, Sort Lines Ascending/Descending, Join Lines
- ✅ Indent guide (`editor.guides.indentation`, warna `editorIndentGuide.background1`): garis di tiap level indentasi, juga menembus baris kosong di dalam blok; digambar sebagai glyph `▏`/`│` di teks baris (tanpa widget tambahan), hanya bila lebarnya tepat satu sel font editor
- ✅ `editor.cursorStyle` (line, block, underline, line-thin, block-outline, underline-thin): gaya block/underline menata karakter di bawah kursor (tanpa widget, teks tidak bergeser), termasuk di akhir baris; kursor sengaja tidak berkedip (CPU idle ~0%)
- ✅ Bracket pair colorization (`editor.bracketPairColorization.enabled`, default aktif seperti VS Code): warna `editorBracketHighlight.foreground1–3` per kedalaman, penutup tanpa pasangan merah; bracket di string/komentar tetap warna token. Kedalaman di awal baris di-cache per versi dokumen dan diperpanjang saat scroll; scan byte satu lintasan (~1,2 ms untuk file 11 ribu baris), nonaktif di atas 5 juta karakter
- ✅ Sticky scroll (`editor.stickyScroll.enabled`, default aktif seperti VS Code): baris pembuka blok yang melingkupi baris teratas (maks. 5, dari indentasi) tetap di atas editor saat scroll, klik untuk melompat ke sana; warna `editorStickyScroll.background` dan bayangan `editorStickyScroll.shadow`
- ✅ Code folding seperti VS Code (berbasis indentasi, fallback VS Code tanpa folding provider): Fold (Ctrl+Shift+[) dan Unfold (Ctrl+Shift+]) di kursor, klik gutter untuk fold/unfold, Fold All/Unfold All; chevron di gutter dan placeholder `⋯` di baris yang dilipat; lipatan disimpan di `Document` dan ikut setiap edit, undo, redo; kursor yang masuk ke lipatan membukanya; klik, caret, scroll, sticky scroll, highlight memakai pemetaan baris↔row
- ✅ Folding: panah atas/bawah melompati lipatan (tidak membukanya) seperti VS Code; lipatan file terbuka disimpan di sesi folder dan kembali saat dibuka lagi
- ✅ Folding range dari language server (`textDocument/foldingRange`, `lineFoldingOnly`): diminta tiap file aktif atau teksnya berubah (satu request sekaligus), menggantikan indentasi untuk Fold, klik gutter, Fold All (mis. blok komentar, `#region`); tanpa server atau tanpa jawaban kembali ke indentasi; diuji dengan clangd sungguhan
- ✅ `editor.showFoldingControls`: "always" memberi chevron di setiap baris yang bisa dilipat (dicek per baris terlihat, O(1): baris teks berikutnya lebih menjorok, atau rentang server), "mouseover" (default) hanya baris terlipat, "never" tanpa chevron; biaya ketik sama dengan tanpa chevron
- ☐ Folding lanjutan: chevron saat hover (butuh redraw saat pointer bergerak di gutter), rentang LSP dipetakan lewat edit sebelum jawaban berikutnya
- ✅ Sticky scroll berwarna sintaks: baris yang dipin di-highlight sendiri (jendela kecil per baris) dan di-cache per versi dan set baris
- ✅ Sticky scroll dari simbol language server (model `outlineModel` bawaan VS Code): baris nama simbol yang badannya melewati baris teratas; tanpa server tetap dari indentasi
- ✅ Indent Line / Outdent Line (Ctrl+] / Ctrl+[, menu Edit) untuk baris terpilih dengan atau tanpa seleksi; Trigger Parameter Hints (Ctrl+Shift+Space) meminta signature help; Ctrl+Space hanya tanpa Shift
- ✅ Expand/Shrink Selection (Shift+Alt+→/←, Ctrl+Shift+Cmd di macOS, menu Selection): kata → isi string → string → isi bracket → bracket → teks baris → baris → dokumen; Shrink kembali lewat riwayat selama seleksi tidak berubah; node sintaks tree-sitter (ekspresi, statement, item) ikut jadi langkah untuk bahasa yang didukung
- ✅ Cursor Undo (Ctrl+U, menu Selection, `cursorUndo`): kembali ke posisi kursor sebelumnya selama teks tidak berubah (50 langkah); Cursor Redo (Ctrl+Shift+U, `cursorRedo`) maju lagi sampai kursor dipindah sendiri
- ✅ Seleksi kolom (Shift+Alt+drag) seperti VS Code: satu seleksi per baris pada kolom visual yang sama (tab 4 sel), baris yang lebih pendek mendapat kursor di ujungnya
- ✅ Column Selection Mode (menu Selection, palette, item status bar "Column Selection"): Shift+panah menumbuhkan seleksi kotak per baris/kolom, drag biasa memilih kotak
- ✅ Expand Selection memakai `textDocument/selectionRange` language server bila ada (mis. clangd untuk C/C++), digabung dengan node tree-sitter dan unit teks; jawaban basi diabaikan, tekan lagi saat menunggu langsung jalan tanpa server; diuji dengan clangd sungguhan
- ✅ PageUp/PageDown (Shift: dengan seleksi): setiap kursor pindah satu layar kurang satu baris dan view ikut bergulir sejauh itu; mengikuti baris word wrap dan lipatan; sebelumnya tombol ini tidak berbuat apa-apa
- ✅ Scroll tanpa memindah kursor seperti VS Code: Ctrl+Atas/Bawah satu baris (bukan macOS), Alt+PageUp/PageDown satu halaman (`scrollLineUp/Down`, `scrollPageUp/Down`); Ctrl+PageUp/PageDown berpindah editor
- ✅ Triple-click memilih satu baris beserta line break-nya seperti VS Code (klik keempat mulai lagi)
- ✅ Drag setelah double-click menumbuhkan seleksi per kata, setelah triple-click per baris, ke depan maupun ke belakang dari unit pertama
- ✅ Drag & drop teks di editor (`editor.dragAndDrop`): seret seleksi untuk memindahkannya (Ctrl/Option menyalin), satu langkah undo, teks yang dipindah tetap terpilih; dilepas di tempat sama berarti klik biasa
- ☐ Drag & drop teks lanjutan: caret penanda tempat jatuh, banyak seleksi
- ✅ Perbaikan jeda saat membuka file: pekerjaan yang memblok (git, file, proses, timer) tidak lagi berjalan di thread executor iced (yang juga membawa pesan jendela) tetapi di thread sendiri; sebelumnya membuka kembali file bisa tertahan ~1 detik sampai timer selesai. Benchmark baru `--bench-open N` (buka file berikutnya setiap frame): rata-rata 13–18 ms, maksimum ~50 ms (sebelumnya puncak 1–2 detik)
- ✅ `verdigris .` dari terminal mengembalikan terminal seketika seperti `code .`: editor dijalankan ulang terlepas dari terminal (process group sendiri, tanpa stdin/stdout/stderr); `--wait`/`-w` menahan sampai jendela ditutup (mis. sebagai editor git); Windows sudah program GUI
- ☐ Seleksi kolom dengan Ctrl+Shift+Alt+panah (di Linux bentrok dengan Copy Line)
- ✅ Enter dengan auto-indent seperti VS Code: baris baru mempertahankan indentasi, satu level lebih dalam setelah `{` `[` `(` atau `:` di akhir, dan di antara pasangan (`{|}`) penutup pindah ke barisnya sendiri dengan kursor di baris terindentasi di tengah; mengikuti `editor.tabSize`/`insertSpaces`, multi-cursor, satu langkah undo
- ✅ Bracket penutup yang diketik sebagai karakter pertama di barisnya kembali ke indentasi pembukanya (aturan decrease-indent VS Code), satu langkah undo dengan ketikannya
- ✅ Indentasi dan line ending seperti VS Code: `editor.detectIndentation` (default aktif) menebak indentasi tiap file yang dibuka (tab atau spasi, 2/4/8); item status bar "Spaces: 4" membuka Indent Using Spaces/Tabs, Tab Size 2/4/8, Convert Indentation to Spaces/Tabs (per file); "LF"/"CRLF" membuka Select End of Line Sequence yang mengubah semua line break (satu langkah undo)
- ✅ Enter melanjutkan komentar seperti aturan onEnter VS Code: `///` dan `//!` (doc comment), `/**` menjadi ` * `, baris ` * ` berlanjut, `/**|*/` membuka baris ` * ` dengan `*/` di bawahnya; komentar `//` biasa tidak
- ✅ Outdent klausa seperti aturan decrease-indent Python di VS Code: mengetik `:` pada `else:`, `elif ...:`, `except ...:`, `finally:` yang masih sejajar isi blok memindahkannya ke indentasi baris pembuka blok
- ☐ Aturan indentasi/onEnter dari ekstensi bahasa (indentationRules/onEnterRules per bahasa)
- ✅ Indent guide aktif seperti VS Code (`editorIndentGuide.activeBackground`): guide blok tempat kursor (atau blok yang dibuka baris kursor) digambar lebih terang di baris-baris blok itu, baris kosong di dalamnya ikut
- ✅ Pasangan bracket disorot di setiap kursor (kursor utama di mana pun, kursor lain bila barisnya terlihat, maksimal 100)
- ☐ Bracket lanjutan: rescan inkremental dari baris yang diedit, abaikan bracket di string/komentar
- ✅ Find dengan regex ([ADR-0014](adr/0014-regex-find.md)): toggle Use Regular Expression, Alt+C/Alt+W/Alt+R (juga saat mengetik di input find), Match Case dan Whole Word tetap berlaku, `^`/`$` per baris, Replace dan Replace All mengekspansi `$0`/`$1`/`${name}`, `\n`, `\t`; pola tidak valid = tidak ada hasil; waktu linear (crate `regex`)
- ✅ Search workspace (Ctrl+Shift+F) dengan toggle Match Case, Match Whole Word, dan Use Regular Expression seperti VS Code; Replace All mengekspansi `$1` dalam mode regex (file terbuka di buffer, lainnya di disk). `Matcher` mengompilasi regex sekali untuk semua baris semua file
- ✅ Search: files to include / files to exclude (tombol "…" seperti VS Code): glob dipisah koma, `*`/`?` dalam satu segmen, `**` lintas segmen, `{a,b}`, `[...]`; pola tanpa `/` cocok dengan nama file/folder di mana saja; exclude menang; dicocokkan dengan regex (tanpa dependensi baru)
- ✅ Find in Selection (Alt+L, tombol di find widget): pencocokan hanya di dalam seleksi saat widget dibuka (atau baris kursor); Preserve Case (Alt+P, di baris Replace): replace mengikuti huruf besar/kecil tiap match (`foo`/`Foo`/`FOO`)
- ✅ Riwayat find seperti VS Code: Up/Down di input find menelusuri pencarian sebelumnya (20 terakhir, tanpa duplikat, tetap ada setelah widget ditutup); query dicatat saat Enter, tombol tutup, atau Escape
- ✅ Riwayat Search view: Up/Down di input pencarian Search menelusuri query sebelumnya (teks yang sedang diketik ikut disimpan), dicatat saat Enter, saat membuka hasil, atau saat menelusuri; panah di input itu tidak lagi menggerakkan kursor editor
- ✅ Riwayat replace di widget find: Up/Down di input replace menelusuri pengganti sebelumnya (dicatat tiap Replace/Replace All dan saat widget ditutup)
- ✅ Riwayat replace di Search view: Up/Down di input Replace menelusuri pengganti sebelumnya (dicatat saat Replace All)
- ☐ Find lanjutan: scope ikut bergeser saat mengedit
- ✅ Ukuran group split bisa di-drag lewat sash di antaranya (berdampingan: tepi kanan, bertumpuk: tepi atas), minimal 120 px; group baru atau yang ditutup membagi rata lagi; ukuran hasil drag disimpan di sesi folder
- ☐ Split lanjutan: grid campuran (kanan dan bawah sekaligus), drag tab antar group, kursor terpisah per group
- ✅ Pulihkan sesi per folder seperti VS Code: file yang terbuka beserta kursornya, scroll file aktif, folder Explorer yang terbuka, layout (side bar, panel, secondary side bar, status bar, ukuran); disimpan saat jendela ditutup di `sessions.json` (30 folder terakhir)
- ✅ Hot exit seperti VS Code (`files.hotExit`, default `onExit`): perubahan yang belum disimpan dan tab Untitled disimpan sebagai backup saat sesi disimpan/jendela ditutup, lalu kembali sebagai perubahan belum disimpan (satu undo mengembalikan isi disk); file di disk tidak disentuh
- ✅ Ukuran jendela dan status maximized diingat di sessions.json dan dipakai saat start berikutnya (jendela maximized menyimpan ukuran sebelumnya; tidak saat fullscreen benchmark; ikut zoom jendela)
- ✅ Split group kembali dengan sesi folder: tab tiap group, tab aktifnya, arah split (kanan/bawah), dan group yang difokus
- ✅ Setiap tab mengingat posisi scroll-nya: kembali ke tab membuka tempat terakhir (sebelumnya selalu ke atas), dan posisi semua tab disimpan di sesi folder
- ☐ Sesi lanjutan: ukuran group, hot exit untuk file tunggal dan saat crash
- ✅ Settings seperti VS Code:
  - **Editor Settings** (Ctrl+,): pencarian, kategori, kontrol per jenis, tanda "modified", Reset, dan Open Settings (JSON).
  - **Pengaturan yang berlaku** (`settings.json`, kunci VS Code):
    - `editor.tabSize`, `editor.insertSpaces`, `editor.autoClosingBrackets`;
    - `files.autoSave` (afterDelay / onFocusChange) dan `files.autoSaveDelay`;
    - `files.trimTrailingWhitespace`, `files.insertFinalNewline`;
    - `workbench.colorTheme`, `workbench.iconTheme`, `workbench.sideBar.location`, `workbench.statusBar.visible`;
    - `window.restoreWindows` dan pengaturan AI chat.
  - **`settings.json` yang diedit di luar** langsung diterapkan.
  - **Layout** disimpan ~1 detik setelah berubah, dan layout terakhir dipakai juga untuk file tunggal dan folder baru.
  - **Menu Accounts** (GitHub CLI, identitas Git, Claude Code, AI chat) dan **menu Manage (⚙)** di bawah activity bar.
- ✅ Zoom jendela seperti VS Code: View: Zoom In/Out (Ctrl+= / Ctrl+-) dan Reset Zoom, 20% per langkah (-8 sampai 8), disimpan sebagai `window.zoomLevel` dan bisa diatur di Settings
- ✅ Settings per workspace seperti VS Code: `.vscode/settings.json` folder yang dibuka menimpa settings user (nilai tidak valid jatuh ke milik user), dipantau dan langsung diterapkan saat berubah; file tunggal tidak membacanya
- ✅ `editor.fontSize` seperti VS Code: hanya teks editor (gutter ikut), tinggi baris = round(1,35 × ukuran) sama dengan VS Code, lebar sel diukur ulang sehingga klik, scroll, dan kartu hover/completion tetap tepat; terminal dan workbench tidak berubah
- ✅ Word wrap seperti VS Code: View: Toggle Word Wrap (Alt+Z, menu View), `editor.wordWrap` (off/on/wordWrapColumn/bounded) dan `editor.wordWrapColumn`; putus setelah spasi terakhir yang muat (atau di tengah kata), baris lanjutan tanpa nomor, klik/caret/scroll/folding/sticky memakai peta baris↔row yang sama; lebar baris diukur sekali lintasan byte dan layout di-cache per versi/lebar/lipatan (mengetik dengan wrap ≈ tanpa wrap)
- ✅ Word wrap: panah atas/bawah (dan Shift untuk memperluas) bergerak per baris di layar dengan kolom visual yang sama, multi-cursor
- ☐ Word wrap lanjutan: kolom "sticky" melewati baris pendek, indentasi baris lanjutan (`wrappingIndent`), seleksi kolom per baris visual
- ☐ Settings lanjutan: font family, `editor.lineHeight`, ukuran font view diff, word wrap, keybindings (Keyboard Shortcuts), tab Workspace di Settings editor, tema dari settings workspace, Settings Sync
- ✅ Terminal terintegrasi ([ADR-0008](adr/0008-integrated-terminal.md)): shell login di pseudo-terminal (ConPTY di Windows), tab TERMINAL di panel (Ctrl+`), warna ANSI/256/truecolor dari tema, ukuran mengikuti panel, scrollback, paste Ctrl+Shift+V, di-spawn saat pertama dibuka
- ✅ View Claude Code: CLI `claude` di terminal secondary side bar ([ADR-0008](adr/0008-integrated-terminal.md))
- ✅ Panel Claude Code seperti ekstensi VS Code ([ADR-0010](adr/0010-claude-code-panel.md)): CLI `claude` lewat stream-json, kartu tool, pertanyaan izin, mode, model, konteks file/seleksi, riwayat sesi dan resume
- ☐ Claude Code lanjutan: streaming per token, diff Edit di editor, server MCP IDE, lampiran gambar
- ✅ Terminal: seleksi dengan drag dan double-click (kata), copy Ctrl+Shift+C (Cmd+C di macOS), beberapa terminal di panel (New Terminal Ctrl+Shift+`, Kill Terminal, daftar terminal di header panel)
- ✅ Split Terminal seperti VS Code (Ctrl+Shift+5, Cmd+\\ di terminal macOS, tombol di header panel, View > Split Terminal): dua terminal berdampingan dengan ukuran, fokus, input, dan output masing-masing; Kill Terminal menutup yang difokus, sisanya jadi terminal aktif
- ✅ Menu klik kanan di terminal: Copy, Paste, Select All (layar), New Terminal, Split Terminal, Kill Terminal; bekerja pada terminal yang diklik (ikut difokus)
- ☐ Terminal lanjutan: mouse reporting untuk program TUI, seleksi yang bertahan saat scroll, split lebih dari dua, nama terminal dari proses yang berjalan
- ✅ File watcher (ADR-0012): tab tanpa perubahan yang belum disimpan mengikuti isi disk (satu edit minimal yang bisa di-undo), Explorer, daftar Quick Open, dan status Git ikut diperbarui; hanya folder yang terlihat yang dipantau, tanpa rekursi
- ✅ Konflik saat save: file yang berubah di disk sejak dibuka atau disimpan tidak ditimpa diam-diam; bar di atas editor menawarkan Compare (disk ↔ perubahan Anda), Overwrite, dan Revert; File: Revert File
- ✅ Penanda tab "(deleted)" seperti VS Code: file yang dihapus di disk tetap terbuka dengan nama dicoret, tanpa jadi "belum disimpan"; hilang saat file kembali (mis. git checkout) atau disimpan ulang
- ✅ File: New Window (Ctrl+Shift+N, proses baru), Open File... (Ctrl+O) dan Open Folder... lewat prompt path di aplikasi (`~` dan path relatif folder), Open Recent... (Ctrl+R, folder dari `sessions.json`, terbaru dulu); membuka folder mengganti jendela ini seperti VS Code (sesi dan hot exit disimpan dulu)
- ✅ Kelola tab seperti VS Code: Close All Editors, Close Other Editors, Close Editors to the Right, Close Saved Editors (Command Palette; tab dengan perubahan belum disimpan tetap terbuka), Reopen Closed Editor (Ctrl+Shift+T, 20 terakhir, kembali ke posisi kursor), klik tengah menutup tab, menu klik kanan pada tab (Close, Close Others, Close to the Right, Close Saved, Close All, Copy Path, Copy Relative Path) yang tetap di dalam jendela; menu klik kanan di teks editor (Go to Definition, Go to References, Rename Symbol, Change All Occurrences, Format Document, Quick Fix, Cut/Copy/Paste, Command Palette) yang memindah kursor ke titik klik kecuali di dalam seleksi
- ✅ Operasi file di Explorer seperti VS Code: tombol New File, New Folder, Collapse Folders di baris folder; Explorer: New File/New Folder/Rename/Delete di Command Palette, pada entri yang terakhir diklik (atau file aktif). Nama divalidasi (tidak bisa keluar folder, `a/b.rs` membuat folder), tidak pernah menimpa yang sudah ada, tab yang terbuka ikut saat di-rename; Delete minta konfirmasi dua kali dan tab yang terbuka jadi "(deleted)"; Copy Path / Copy Relative Path; menu klik kanan pada entri (New File, New Folder, Copy Path, Copy Relative Path, Rename, Delete)
- ✅ Delete di Explorer memindahkan ke trash OS ([ADR-0015](adr/0015-os-trash.md)): freedesktop Trash di Linux (bisa dipulihkan file manager), Finder di macOS, Recycle Bin di Windows; Explorer: Delete Permanently terpisah; keduanya konfirmasi dua kali
- ✅ Bagian OUTLINE di Explorer seperti VS Code: simbol file aktif dari language server (bertingkat, ikon simbol VS Code), klik untuk melompat; diperbarui saat file atau teksnya berubah (satu permintaan sekaligus, hanya saat terlihat), bisa dilipat dan diubah tingginya
- ✅ Breadcrumbs simbol seperti VS Code: setelah nama file tampil rantai simbol di sekitar kursor (`impl S › go`, dengan ikon), dan OUTLINE menyorot simbol di kursor; `DocumentSymbol` kini membawa range penuh dari LSP, simbol diminta setiap file aktif atau teksnya berubah (satu permintaan sekaligus)
- ✅ Klik breadcrumb: folder/file menampilkannya di Explorer (folder di jalurnya dibuka, Explorer dapat fokus), simbol membuka daftar simbol sejajarnya
- ✅ Filter di OUTLINE: kotak Filter di bawah judul, simbol yang namanya cocok (tanpa beda huruf besar) tampil bersama simbol induknya
- ✅ Klik simbol di breadcrumb membuka daftar simbol sejajarnya (induk yang sama), yang sedang dibuka terpilih; memilih pindah ke sana
- ✅ Urutan OUTLINE (Sort By seperti VS Code): Position, Name, Category lewat tombol di judul; anak simbol diurutkan di bawah induknya
- ☐ Outline lanjutan: Follow Cursor bisa dimatikan, Collapse All
- ✅ Keyboard di Explorer seperti VS Code: setelah klik di pohon, Atas/Bawah memindah seleksi (disorot), Kanan/Kiri membuka/menutup folder, Enter membuka file (bukan preview, fokus pindah ke editor) atau folder, F2 rename, Delete ke tempat sampah, Shift+Delete permanen; ketikan biasa tidak masuk ke editor
- ✅ Cut/Copy/Paste file dan folder di Explorer (Ctrl+X/C/V di pohon, menu klik kanan): nama bebas seperti VS Code (`a copy.rs`, `a copy 2.rs`), tidak pernah menimpa, folder tidak bisa ke dalam dirinya sendiri, Cut memindah dan tab yang terbuka ikut; disalin di luar thread UI
- ✅ `explorer.autoReveal` (default on): saat file aktif berganti, folder di jalurnya dibuka di Explorer dan file itu terpilih (fokus tetap di editor); File: Reveal Active File in Explorer View (palette, menu klik kanan tab) menampilkan dan memfokuskannya
- ✅ Drag & drop di Explorer: seret file/folder ke folder (atau ke file, berarti foldernya) untuk memindahkan; nama bebas bila bentrok, tidak ke dalam dirinya sendiri, tab ikut; tanpa pesan saat hover (hanya press/drag/release)
- ✅ Konfirmasi drag & drop (`explorer.confirmDragAndDrop`, default on): "Are you sure you want to move ... into ...?" dengan Move/Cancel, Enter/Escape
- ✅ Drop file dari file manager ke jendela: file dibuka (tab tetap, bukan preview), folder di dalam workspace ditampilkan di Explorer, folder lain dibuka menggantikan jendela ini
- ☐ Explorer lanjutan: filter dengan mengetik, Paste banyak file sekaligus
- ✅ Preview tab seperti VS Code (`workbench.editor.enablePreview`): klik tunggal di Explorer membuka file di tab preview (judul italic) yang diganti klik berikutnya; tetap terbuka setelah diedit atau tabnya di-double-click; file yang sudah terbuka cukup diaktifkan
- ✅ Pin tab seperti VS Code (View: Pin Editor / Unpin Editor, Ctrl+K Shift+Enter, menu klik kanan tab): tab yang dipin pindah ke depan dengan ikon pin (klik untuk unpin), tidak ikut ditutup Close Others/to the Right/Saved/All
- ✅ Tab yang dipin disimpan di sesi folder dan kembali dipin di depan saat folder dibuka lagi
- ☐ Tab lanjutan: preview juga dari Quick Open, double-click di Explorer untuk pin
- ☐ Dialog file native
- ✅ Syntax highlighting tree-sitter (Rust, TOML, JSON, Python, JS/JSX, TS/TSX, Bash) dengan warna token VS Code, per jendela layar ([ADR-0004](adr/0004-syntax-highlighting.md)); ketik 6,4 ms/frame
- ✅ Regresi scroll diperbaiki: 89,5 → 20,8 ms/frame di 1080p (editor lama 18,3 ms). Penyebab: dua lapisan latar penuh di bawah teks yang di-scroll; renderer CPU mengisinya ulang tiap frame. Latar editor kini jadi warna dasar jendela (tema)
- ✅ Scroll ~6× lebih cepat ([ADR-0013](adr/0013-scroll-performance.md)): 34 → 5,9 ms/frame. Baris yang terlihat menyimpan hasil shaping-nya per nomor baris (widget `lines`, menggantikan `keyed_column` yang mencocokkan state berdasarkan posisi). `iced_tiny_skia` di-vendor dengan tiga patch: glyph kosong di-cache, clip mask hanya dihapus di bagian yang terakhir diisi, dan quad/border persegi yang terpotong diisi tanpa mask. Jendela normal (dengan strip resize) kini sama cepat dengan fullscreen
- ✅ Integrasi git lewat CLI `git` ([ADR-0005](adr/0005-git-cli.md)): warna dan huruf status di Explorer (folder ikut berwarna), branch di status bar, view Source Control (Ctrl+Shift+G: stage/unstage per file atau semua, commit; menu klik kanan per file: Open Changes, Open File, Stage/Unstage, Discard, Copy Path, Copy Relative Path), Timeline riwayat file aktif di bawah Explorer
- ✅ Quick diff: marker gutter (tambah/ubah/hapus) terhadap versi index, diperbarui saat mengetik; diff view inline dari Source Control (staged: HEAD ↔ index, belum staged: index ↔ buffer), tombol Open File per baris
- ✅ Git: Checkout to… (klik branch di status bar; + Create new branch), Pull, Push (publish otomatis bila belum ada upstream), Fetch, Sync (↓behind ↑ahead di status bar), Discard Changes per file dan semua (dikonfirmasi lewat kartu "Are you sure ... IRREVERSIBLE!" dengan tombol Discard/Cancel, tanpa tombol keyboard yang menjalankannya; file untracked dihapus), diff berdampingan dengan toggle inline; perintah "Git: …" di Command Palette
- ✅ Git stash seperti VS Code (Command Palette): Git: Stash, Stash (Include Untracked) dengan pesan opsional (prompt seperti VS Code, `git stash push -m`), Pop Latest Stash, Apply Latest Stash, Pop/Apply/Drop Stash... (quick pick daftar stash); berjalan di background lalu status git diperbarui
- ✅ Git: Stage Selected Ranges (Ctrl+K Ctrl+Alt+S, Command Palette) seperti VS Code: hanya perubahan yang menyentuh baris terpilih/kursor masuk index (`git hash-object` + `update-index`, filter clean/line ending ikut), file tetap; file yang belum dilacak di-stage utuh; diuji dengan git sungguhan
- ✅ Git: Revert Selected Ranges (Ctrl+K Ctrl+R): perubahan belum di-stage di baris terpilih/kursor dikembalikan ke teks index sebagai satu edit (satu langkah undo), perubahan lain tetap
- ☐ Git lanjutan: unstage per hunk, merge conflict view, graph riwayat
- ✅ Preview file ([ADR-0011](adr/0011-file-previews.md)): Markdown (Ctrl+Shift+V, atau di samping dengan update langsung; HTML README ikut tampil), gambar sebagai tab viewer, SVG, HTML lewat browser, file biner lewat aplikasi sistem
- ☐ Preview lanjutan: warna blok kode, gambar remote, anchor, zoom gambar
- ☐ Parsing inkremental tree-sitter, Markdown, injection
- ✅ Tema warna VS Code ([ADR-0007](adr/0007-vscode-themes-and-vsix.md)): 10 tema bawaan VS Code dibundel, tema dari ekstensi terpasang (`~/.verdigris`, `~/.vscode`, `~/.vscode-oss`), picker dengan preview langsung (File > Color Theme), disimpan di `settings.json`; key yang tidak diset jatuh ke default registry VS Code
- ✅ `keybindings.json` user seperti VS Code (di samping settings.json, JSON dengan komentar): string key VS Code (`ctrl+shift+k`, chord `ctrl+k ctrl+d`), ±120 command id VS Code dipetakan ke perintah Verdigris, `-command` membebaskan key dari default, binding user menang atas default; berlaku begitu file disimpan; Preferences: Open Keyboard Shortcuts (JSON) (Ctrl+K Ctrl+S)
- ✅ Chord default VS Code: Ctrl+K Ctrl+O (Open Folder), Ctrl+K Ctrl+0/J (Fold/Unfold All), Ctrl+K Ctrl+[/] , Ctrl+K Ctrl+W, Ctrl+K U, Ctrl+K Ctrl+T, Ctrl+K Ctrl+C/U, Ctrl+K Ctrl+F, Ctrl+K V, Ctrl+K P (Cmd di macOS), dengan pesan "(Ctrl+K) was pressed. Waiting for second key of chord..."
- ✅ Editor Keyboard Shortcuts seperti VS Code (Ctrl+K Ctrl+S, Preferences: Open Keyboard Shortcuts): semua perintah dengan keybinding, sumber (Default/User), dan command id VS Code; pencarian; pilih baris, tekan kombinasi tombol (chord dua langkah juga, mis. Ctrl+K Ctrl+X) lalu Enter untuk mengikatnya (Escape batal), ditulis ke `keybindings.json` sebagai teks sehingga komentar pengguna tetap utuh, langsung berlaku; tombol Remove menulis entri `-command` (Remove Keybinding)
- ✅ Reset Keybinding di Keyboard Shortcuts: tombol Reset pada baris dengan sumber User memotong entri perintah itu (binding dan `-command`) dari `keybindings.json` sebagai teks, komentar lain tetap; key default kembali
- ☐ Keymap lanjutan: klausa `when`, key `mac`/`linux`/`win`, Remove hanya untuk key tertentu bila satu perintah punya beberapa key

**Keluar bila**: memenuhi target startup <150 ms dan RAM idle <80 MB (atau target direvisi lewat ADR berdasarkan data ukur).

## Fase 3 — LSP & DAP

- ✅ `verdigris-lsp` ([ADR-0006](adr/0006-lsp-client.md)): spawn lazy per server (rust-analyzer, pyright, typescript-language-server, bash-language-server; override lewat `VERDIGRIS_LSP_*`), handshake tanpa memblok UI, encoding posisi utf-32/utf-16 ↔ char, sinkronisasi teks penuh per versi
- ✅ Diagnostics: garis bawah berwarna per severity, panel Problems (klik untuk lompat), jumlah error/warning di status bar; Go to Definition (F12)
- ✅ Completion (saat mengetik, `.`/`::`, Ctrl+Space; filter fuzzy lokal; ikon dan warna simbol VS Code) dan hover (mouse diam 400 ms, signature + dokumentasi)
- ✅ Format Document (Shift+Alt+F / Ctrl+Shift+I), Rename Symbol (F2, lintas file sebagai tab belum disimpan, satu langkah undo per file), signature help saat mengetik argumen
- ✅ Go to Symbol in Editor (Ctrl+Shift+O, `@` di Quick Open, outline bertingkat) dan Go to References (Shift+F12, satu hasil langsung lompat, lebih dari satu sebagai quick pick berisi baris kodenya); clangd (C/C++) dan gopls (Go) terdaftar sebagai server
- ✅ Go to Symbol in Workspace (Ctrl+T, `#` di Quick Open) lewat `workspace/symbol`: server file aktif (atau server yang sedang jalan) ditanya ulang tiap ketikan, jawaban lama dibuang, hasil diberi skor fuzzy dan menampilkan container serta path file
- ✅ Quick Fix / code action (Ctrl+., "Quick Fix..." di Command Palette): diagnostics yang menyentuh seleksi ikut dikirim, aksi yang membawa edit tampil sebagai quick pick (preferred di atas), edit lintas file diterapkan seperti Rename (satu langkah undo per file); diuji end-to-end dengan clangd
- ✅ `editor.formatOnSave`: Save meminta Format Document ke language server, menerapkan edit lalu menyimpan; tanpa server, gagal, atau tanpa jawaban dalam 1 detik tetap disimpan apa adanya (edit yang telat dibuang)
- ✅ Go to Next/Previous Problem seperti VS Code: F8 / Shift+F8 lintas file (menu Go), Alt+F8 / Shift+Alt+F8 di file aktif; urutan panel Problems, berputar, hint dilewati, pesan masalah tampil di status bar
- ✅ Word-based suggestions seperti VS Code (`editor.wordBasedSuggestions`, default `currentDocument`): file tanpa language server (dan file Untitled) mendapat completion dari kata-kata dokumen, yang terdekat dulu
- ☐ Code action lanjutan: lampu bohlam, `workspace/executeCommand`, `codeAction/resolve`, Refactor... (Ctrl+Shift+R), Source Action
- ✅ Find All References (Shift+Alt+F12, `references-view.findReferences`): hasil di tab REFERENCES panel bawah, dikelompokkan per file dengan baris kodenya, klik untuk menuju; Go to References (Shift+F12) tetap quick pick
- ✅ Go to Type Definition dan Go to Implementations (Ctrl+F12, menu Go): `textDocument/typeDefinition` melompat seperti Go to Definition, `textDocument/implementation` melompat bila satu dan menampilkan daftar bila banyak; diuji dengan clangd sungguhan (C++ virtual)
- ✅ Peek Definition (Alt+F12, menu Go): kartu di bawah kursor berisi baris-baris definisi (baris target disorot) dan judul file:baris yang bisa diklik untuk membukanya; Escape, klik di editor, edit, atau ganti tab menutupnya
- ✅ Ctrl+Click (Cmd+Click di macOS) ke definisi seperti VS Code; Alt+Click tetap menambah kursor
- ☐ Sinkronisasi inkremental; peek references dan edit di dalam peek, inlay hint, snippet
- ☐ `verdigris-dap`: launch/attach, breakpoint, step, stack/variables, debug console
- ☐ Konfigurasi server dari `settings.json` / `launch.json` gaya VS Code

**Keluar bila**: rust-analyzer & debug (CodeLLDB atau debugpy) bekerja end-to-end di 3 OS.

## Fase 4 — AI Agent sidebar

- ✅ `verdigris-ai` ([ADR-0009](adr/0009-ai-chat-and-network.md)): port `LlmProvider`; adapter Anthropic (Claude Opus 5.5, fallback server-side) dan OpenAI-compatible (termasuk Ollama/LM Studio lokal); API key dari environment
- ✅ Streaming SSE dengan Stop; UI chat di sidebar (Ctrl+Alt+I) dengan file aktif dan seleksi sebagai konteks
- ☐ Tool calling: read_file, search, write_file (sebagai diff), run_terminal, semuanya dengan konfirmasi user
- ☐ Diff preview → apply sebagai `Transaction` (bisa di-undo)
- ⏳ Manajemen konteks: ✅ file aktif (potongan di sekitar kursor bila panjang) dan seleksi; ☐ diagnostics, batas token
- ☐ Kompatibilitas ACP (Agent Client Protocol) untuk agent eksternal

**Keluar bila**: agent dapat mengusulkan dan menerapkan perubahan multi-file dengan preview + undo, dan RAM idle tidak naik ketika sidebar belum dibuka.

## Fase 5 — Plugin & VS Code extension bridge

- ☐ Layer 1 lengkap: snippets, TextMate grammar fallback, `package.json` contributes (deklaratif)
- ☐ Layer 2: runtime WASM (`wasmtime`, component model/WIT) dengan API Verdigris yang ter-sandbox dan berbasis capability
- ☐ Layer 3: sidecar Node.js Extension Host opsional (JSON-RPC via stdio), shim subset API `vscode`, di-spawn hanya saat ekstensi JS aktif, dengan daftar API yang didukung terdokumentasi
- ✅ Install `.vsix` (File > Install Extension from VSIX): ekstrak aman (zip slip, batas ukuran, atomik), tema langsung bisa dipilih ([ADR-0007](adr/0007-vscode-themes-and-vsix.md))
- ✅ View Extensions: cari dan pasang color theme dari Open VSX (SHA-256 diverifikasi), daftar dan uninstall ekstensi terpasang ([ADR-0007](adr/0007-vscode-themes-and-vsix.md))
- ✅ File icon theme (Material Icon Theme, vscode-icons, dll.): ikon SVG di Explorer dan tab, File > File Icon Theme dengan preview ([ADR-0007](adr/0007-vscode-themes-and-vsix.md))
- ☐ Ekstensi selain tema (grammar, snippet, kode JS) dari Open VSX; yang memakai API di luar subset ditolak dengan pesan jelas

**Keluar bila**: satu ekstensi WASM dan satu ekstensi VS Code JS sederhana berjalan, dan tanpa ekstensi JS tidak ada proses Node yang hidup.
