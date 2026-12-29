# ADR-0007: Tema warna VS Code dan instalasi `.vsix`

- Status: **Accepted**
- Tanggal: 2026-12-29

## Konteks

User ingin memakai tema dan color scheme VS Code, termasuk yang dipasang dari ekstensi. Sebelumnya warna Verdigris adalah konstanta Dark Modern yang disalin manual ke `theme.rs`, sehingga tema tidak bisa diganti saat aplikasi berjalan. Ini adalah bagian deklaratif ("Layer 1") dari Fase 5: membaca file milik ekstensi tanpa menjalankan kodenya.

## Keputusan

### Crate `verdigris-extensions` (adapter)

Crate ini tidak bergantung pada UI. Isinya:

- **Parser tema VS Code**: JSONC (komentar dan trailing comma), rantai `include`, `colors`, dan `tokenColors` (array, atau path ke file `.json`). `null` di `colors` menghapus nilai dari file yang di-include, sama seperti VS Code.
- **Pencocokan scope TextMate**: selector harus prefix utuh per segmen. Selector paling dalam menang; bila sama dalam, rule yang lebih belakang menang. Entri tanpa `scope` menjadi warna teks default.
- **Katalog tema**:
  - 10 tema bawaan VS Code (`extensions/theme-defaults`, lisensi MIT, lihat `themes/LICENSE.txt`) dibundel lewat `include_str!`, sekitar 120 KB di binary.
  - `contributes.themes` dari ekstensi terpasang, termasuk label `%key%` dari `package.nls.json`. Folder yang dibaca, berurutan: `~/.verdigris/extensions`, `~/.vscode/extensions`, `~/.vscode-oss/extensions`. Folder VS Code dan VSCodium hanya dibaca, tidak pernah ditulis. Versi yang tercatat di `.obsolete` dilewati.
- **Instalasi `.vsix`**: isi `extension/` diekstrak ke `~/.verdigris/extensions/<publisher>.<name>-<version>` (huruf kecil, format folder yang sama dengan VS Code).
- **`settings.json` pengguna**:
  - Lokasi: Linux `$XDG_CONFIG_HOME/verdigris`, macOS `~/Library/Application Support/Verdigris`, Windows `%APPDATA%\Verdigris`.
  - Key: `workbench.colorTheme` (sama dengan VS Code), ditambah `verdigris.colorThemePath` dan `verdigris.colorThemeKind` untuk tema dari ekstensi, supaya startup tidak perlu memindai semua ekstensi.

### UI

- `theme.rs` mengubah `ColorTheme` menjadi struct `Colors`. Setiap warna punya:
  - urutan key VS Code yang dicoba, dan
  - fallback default registry VS Code per jenis tema (dark/light), diambil dari `src/vs/platform/theme/common/colors/*.ts`, `src/vs/workbench/common/theme.ts`, `extensions/git/package.json`, dan `symbolIcons.ts`.

  Default bisa merujuk warna di atasnya, misalnya `descriptionForeground = foreground @ 70%` dan `panel.background = editor.background`. Dengan begitu tema yang hanya mengeset sedikit key tetap terlihat seperti di VS Code.
- Warna aktif disimpan dalam `RwLock<Arc<Colors>>` global dan dibaca setiap redraw. Saat ganti tema, isinya diganti utuh. Tema iced (warna clear jendela = `editor.background`) ikut diperbarui.
- Picker **File > Color Theme...** (juga di Command Palette):
  - memakai quick pick di overlay palette;
  - panah atau filter langsung mem-preview tema;
  - Esc atau klik di luar mengembalikan tema semula;
  - Enter menerapkan tema dan menyimpannya ke `settings.json` di background.
- Pemindaian ekstensi (sekitar 40 ms untuk 25 ekstensi besar) berjalan di background saat picker dibuka.
- Tema tersimpan dimuat sebelum frame pertama (sekitar 1 ms), jadi tidak ada kedip tema default.
- **File > Install Extension from VSIX...** membuka prompt path (`~/` diperluas). Instalasi berjalan di background. Bila ekstensi menyumbang tema, picker langsung dibuka, seperti VS Code.

## Dependensi baru

- `zip` 9.7.3 (MSRV 1.88) **tanpa fitur default**, hanya `deflate-flate2`. Fitur aes, bzip2, zstd, lzma, ppmd, dan time tidak ikut.
- `flate2` dengan `rust_backend` (miniz_oxide). Rust murni, tanpa zlib C.
- `serde_json` sudah ada di workspace.

## Keamanan

- **Zip slip**: nama entri lewat `ZipFile::enclosed_name()`. Path absolut atau berisi `..` menggagalkan instalasi. Symlink di dalam arsip ditolak.
- **Zip bomb**: total hasil ekstrak dibatasi 512 MiB dan dihitung saat menyalin, karena ukuran di header zip bisa bohong. Jumlah entri dibatasi 100.000.
- **Nama folder**: `publisher`, `name`, dan `version` hanya boleh berisi huruf, angka, `.`, `-`, `_`, dan tidak diawali titik.
- **Atomik**: ekstrak ke folder `.partial-<pid>` lalu `rename`. Instalasi yang gagal tidak meninggalkan apa pun, dan versi lama baru dihapus setelah ekstrak berhasil.
- Tidak ada kode ekstensi yang dijalankan. Hanya file JSON yang dibaca.
- **`settings.json`** yang rusak tidak pernah ditimpa: penyimpanan ditolak dengan pesan. Penulisan memakai file sementara lalu `rename`.

## Batasan (`// LIMIT:`)

- `tokenColors` berformat `.tmTheme` (plist) dilewati.
- Selector descendant (`meta.x keyword`) dan eksklusi dilewati, karena token tree-sitter tidak membawa scope induk.
- Default high contrast memakai kolom dark/light. Tema HC VS Code sendiri mengeset hampir semua key.
- Komentar di `settings.json` hilang saat Verdigris menulis file.
- Kontribusi ekstensi selain tema (grammar, snippet, kode JS) belum dipakai. Marketplace (Open VSX) belum bisa dijelajah dari dalam aplikasi.
- Chord `Ctrl+K Ctrl+T` belum ada. Picker dibuka lewat menu atau Command Palette.

## Tambahan: browser Open VSX (2026-12-29)

- View **Extensions** (Ctrl+Shift+X) mencari color theme di [Open VSX](https://open-vsx.org): registry terbuka Eclipse Foundation yang dipakai VSCodium. Parameter pencarian: `category=Themes`, diurutkan menurut jumlah unduhan. Tanpa query, tema terpopuler ditampilkan.
- **Install:**
  - Unduhan dibatasi 256 MiB.
  - SHA-256 dicocokkan dengan file `.sha256` dari Open VSX. Hash yang tidak cocok ditolak dengan pesan "tampered".
  - Link unduhan harus mengarah ke `https://open-vsx.org/`, karena link berasal dari respons registry. Redirect ke CDN Open VSX tetap diikuti.
  - Setelah itu `install_vsix` yang sama dijalankan, dan picker tema langsung terbuka.
- **Uninstall** hanya menghapus folder langsung di dalam `~/.verdigris/extensions`. Tema yang sedang aktif dari ekstensi itu dikembalikan ke Dark Modern.
- Kategori "Themes" di Open VSX juga berisi icon theme. Ekstensi tanpa color theme tetap terpasang, dengan pesan bahwa tidak ada yang bisa dipakai Verdigris saat ini.
- HTTP lewat `ureq` dan rustls (ADR-0009). SHA-256 memakai `aws-lc-rs`, yang sudah dibawa rustls.

## Tambahan: file icon theme (2026-12-29)

- **Dukungan:** `contributes.iconThemes`, misalnya Material Icon Theme, vscode-icons, dan Catppuccin Icons.
- **Format yang dibaca:** `iconDefinitions` (dengan `iconPath` SVG), `file`/`folder`/`folderExpanded`/`rootFolder*`, `fileNames` (termasuk bentuk `folder/nama`), `fileExtensions`, `folderNames(Expanded)`, `languageIds`, override `light` untuk tema warna terang, dan `hidesExplorerArrows`.
- **Urutan pencocokan seperti VS Code:**
  1. nama file;
  2. ekstensi terpanjang (`test.ts` sebelum `ts`);
  3. language id (peta ekstensi umum ke id bahasa VS Code);
  4. ikon default.

  Pencocokan mengabaikan huruf besar/kecil. Path ikon dinormalkan (`dist/./../icons`), jadi ikon yang sama memakai satu entri cache.
- **Picker:** menu **File → File Icon Theme...** berisi pilihan "None" (default Verdigris) ditambah icon theme dari ekstensi di `~/.verdigris`, `~/.vscode`, dan `~/.vscode-oss`. Preview dimuat di background; Esc atau klik di luar mengembalikan tema sebelumnya dari memori.
- **Penyimpanan:** pilihan disimpan sebagai `workbench.iconTheme` (id, seperti VS Code) plus `verdigris.iconThemePath`.
- **Saat startup:** tema dimuat sesudah frame pertama, karena JSON Material berukuran 450 KB dan butuh sekitar 15 ms.
- **Tampilan:** ikon tampil 16 px di baris Explorer dan di tab, lewat fitur `svg` iced (`resvg`, Rust murni). Renderer tiny-skia menyimpan cache tree SVG dan hasil rasternya per path.
- **Setelah install:** dari Open VSX atau VSIX, picker color theme dibuka bila ekstensi punya color theme; bila tidak, picker icon theme yang dibuka.
- **Pengukuran** (Material, Linux, interleaved):

| | Tanpa icon theme | Dengan Material |
|---|---|---|
| Frame pertama | 108–126 ms | 93–106 ms |
| RSS / USS | 39 / 29 MiB | 44 / 35 MiB |
| Scroll per frame | 38,7–39,8 ms | 39,6–41,4 ms |
| Ketik per frame | 3,8–3,9 ms | 4,1–4,3 ms |

- **Batasan:**
  - Ikon berbasis font (`fontCharacter`, misalnya Seti) dilewati.
  - Ikon PNG belum tampil, karena butuh fitur `image` iced.
  - Ikon belum tampil di Quick Open dan Source Control.

## Tambahan: pencarian semua kategori (2026-12-29)

- **Pencarian dengan kata kunci** mencakup semua kategori. Setiap hasil ditandai apakah termasuk kategori Themes; ini dicek lewat query kedua dengan `category=Themes`.
- **Tanpa kata kunci**, yang tampil tetap tema terpopuler.
- **Install** hanya tersedia untuk tema. Ekstensi lain diberi label "Not supported yet" sampai extension host ada.
- **Claude Code** mendapat tombol "Open Claude Code", yang membuka view native-nya (lihat ADR-0008).
