# Gyroflow Xbox – UWP fáze 0 (diagnostika)

Toto je první ověřovací fáze portu Gyroflow na Xbox Series X/S v režimu Developer Mode.
Cílem je ověřit na skutečné konzoli, že:

- se nainstaluje self-signed MSIX přes Xbox Device Portal,
- aplikace dostane herní paměťový partition (~5 GB) při nastavení App type = Game,
- Rust `gyroflow-core` zkompilovaný pro `x86_64-uwp-windows-msvc` se načte a zafunguje,
- wgpu najde DX12 adaptér na Xboxu a zvládne syntetický stabilizační průchod na GPU,
- bundlovaná databáze lens profilů obsahuje profily pro RunCam Thumb 2.

Video pipeline (Media Foundation decode/encode, `.gcsv`, batch render) v této fázi ještě není.

## Stažení balíčku

1. Na GitHubu otevři **Actions → Xbox UWP Phase 0 → poslední běh** (nebo ho ručně spusť přes **Run workflow**).
2. Stáhni artifact **`GyroflowXbox-msix`** a rozbal ho – uvnitř je `GyroflowXbox.msix`
   (případně i složka `Dependencies` s framework balíčky, pokud je build vygeneruje; viz poznámka níže).

Build běží na `windows-2022` a dělá:

- `cargo build --release --target x86_64-uwp-windows-msvc -Z build-std=std,panic_unwind` pro `xbox/xbox-ffi` (staticlib),
- MSVC UWP DLL `xbox/engine` (C++ wrapper + link Rust staticlib),
- C#/XAML UWP shell `xbox/shell`,
- podepsání dočasným self-signed certifikátem (`CN=GyroflowDev`) a zabalení do MSIX.

## Instalace na Xbox

Předpoklad: konzole v Developer Mode a zapnutý **Remote Access** (nastavení v Dev Home / Developer Settings).

1. Na PC/Linuxu otevři v prohlížeči `https://<IP-konzole>:11443` (Xbox Device Portal).
   Prohlížeč bude varovat před self-signed certem portálu – pokračuj.
2. Otevři **Add** (nebo **My games & apps → Add**) a vyber stažený `GyroflowXbox.msix`.
3. Počkej na dokončení instalace. Certifikát není potřeba na konzoli ručně instalovat – Device Portal testovací balíček přijme.
   Pokud by instalace skončila chybou na chybějící závislost (např. `Microsoft.NET.Native.*`), nahraj v Device Portal
   nejdřív balíčky ze složky `Dependencies` (pokud je artifact obsahuje) a potom znovu `GyroflowXbox.msix`.
4. **Důležité:** v **Dev Home** najdi nainstalovanou aplikaci → **View → View details** a nastav **App type** na **Game**.
   Bez toho dostane aplikace menší paměťový limit (jako běžná App). V reportu se kontroluje jak aktuální limit,
   tak `ExpectedAppMemoryUsageLimit` – u Game by měl být cca 5 GB (na Series X).
5. Spusť aplikaci **Gyroflow Xbox**.

## Ovládání fáze 0

Obrazovka je navržená pro klávesnici (Xbox UWP myš spolehlivě nepodporuje):

- **Enter / mezerník** na zaměřeném tlačítku: aktivace,
- **F5**: znovu spustit self-test,
- **Tab / šipky**: přepínání tlačítek (Spustit self-test, Obnovit info, Uložit log na USB, Ukončit).

Po startu se automaticky spustí inicializace a self-test. Po jeho dokončení se report zkusí automaticky uložit
na všechny připojené USB disky do složky `GyroflowOut\phase0-report.txt` (a vždy také do interního úložiště aplikace
jako `phase0-report.txt`). Tlačítkem **Uložit log na USB** lze uložení zopakovat.

### Co report obsahuje

- verzi OS / zařízení / balíčku,
- `MemoryManager` limity: `AppMemoryUsageLimit`, `ExpectedAppMemoryUsageLimit`, aktuální využití a úroveň,
- verzi Rust FFI,
- kompletní engine log (včetně logu z `gyroflow-core`):
  - zápis do datového adresáře aplikace,
  - seznam wgpu adaptérů a inicializaci GPU kontextu,
  - načtení bundlované databáze lens profilů a počet shod pro `RunCam Thumb 2`,
  - výsledek syntetického 64×64 RGBA8 průchodu přes `WgpuWrapper::undistort_image`,
  - případné chyby/panic hlášky.

Engine log se průběžně zapisuje také do `ApplicationData.Current.LocalFolder\engine.log`.
Pokud USB není vidět nebo se na něj nedá zapisovat, zkopíruj alespoň `phase0-report.txt` z interního úložiště
(nebo pošli celý obsah obrazovky / USB report).

## Časté problémy

- **USB disk se nezobrazí / zápis selže:** ověř, že disk je připojený a formátovaný tak, aby na něj Xbox mohl zapisovat
  (ideálně NTFS nebo exFAT). Zkus jiný USB port/disk. Chyba se objeví v řádku „Report uložen:“.
- **Paměťový limit je malý (~1 GB):** aplikace je stále vedená jako App, ne Game – změň App type v Dev Home podle bodu 4.
- **Self-test selže na wgpu/DX12:** pošli celý report; uvidíme, jestli je potřeba změnit výběr adaptéru nebo vytváření
  DX12 device v UWP.
- **Self-test nenajde profil RunCam Thumb 2:** v databázi jsou profily `RunCam/Runcam_Thumb2_16by9.json` a
  `RunCam/Runcam_Thumb2_4by3.json`; pokud search nevrátí shodu, upravíme dotaz/načítání statických profilů.

## Lokální build (jen na Windows)

Rust část (nightly s `rust-src`):

```powershell
rustup toolchain install nightly --profile minimal --component rust-src
cargo +nightly build --release --manifest-path xbox/xbox-ffi/Cargo.toml `
  --target x86_64-uwp-windows-msvc -Z build-std=std,panic_unwind --target-dir xbox/build/rust
```

C# UWP shell (vyžaduje Visual Studio 2022 s UWP workloadem, UWP C++ nástroji v142 a Windows SDK 10.0.22621 / 10.0.19041):

```powershell
msbuild xbox/shell/GyroflowXbox.csproj /p:Configuration=Release /p:Platform=x64
```

`GyroflowXbox.csproj` si přes target `BuildNativeEngine` sám přebuildí `xbox/engine/GyroflowEngine.vcxproj`
(v142 UWP toolset, Windows SDK 10.0.19041); ten očekává hotový
`xbox/build/rust/x86_64-uwp-windows-msvc/release/gyroflow_xbox_ffi.lib`.
Pro ladění lze použít i konfiguraci `Debug` (odpovídající složka `debug`).

## Struktura

- `xbox/xbox-ffi/` – tenký C ABI (`gf_ffi_*`) nad `gyroflow-core`, staticlib pro UWP.
- `xbox/engine/` – UWP C++ DLL `GyroflowEngine.dll`, exportuje `gf_engine_*` a drží log buffer + `engine.log`.
- `xbox/shell/` – C#/XAML UWP aplikace (fáze 0: diagnostika, klávesnicové ovládání, ukládání reportu na USB).
- `xbox/tools/make_assets.py` – generátor zástupných PNG dlaždic/splashů (bez závislostí).
- `.github/workflows/xbox.yml` – CI build a podepsání MSIX.
