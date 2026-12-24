# dvdredder

Kopierer video fra dvd'er over på Mac'en, også dem macOS kalder tomme, fordi
de aldrig er blevet finaliseret. Der skrives aldrig til diskene.

## Brug

Installér ffmpeg og Rust, og byg appen:

```bash
brew install ffmpeg rust
```

```bash
./mac/installer.sh
```

Åbn derefter **Dvdredder** fra `~/Applications` eller med Spotlight.

1. Tryk **Start**, og sæt en dvd i. Siger macOS, at den er tom, så klik på **Ignorer**.
2. Vent, til disken skubbes ud, og sæt den næste i. Videoen laves færdig i baggrunden.
3. Tryk **Stop**, når der ikke er flere. De sidste videoer bliver gjort færdige.

Bliver programmet afbrudt, fortsætter det med de kopierede diske næste gang.
En disk, der kun var halvt kopieret, skal sættes i igen.

## Resultatet

Alt ligger i `~/Movies/DVD-videoer`, eller den mappe du vælger i appen:

- `DVD 001/DVD 001.mp4`: til at se. Har disken flere optagelser, får hver sin fil.
- `DVD 001/DVD 001 (original).mpg`: videoen i original kvalitet.
- `DVD 001/DVD 001 - billeder.jpg`: ni billeder, så man kan se, hvad der er på disken.
- `oversigt.csv`: alle diske med status.

Appen viser den overordnede mappe, hvis du omdøber en af dem.

| Status | Betydning |
|---|---|
| OK | Længden passer, og alt i videoen kunne læses |
| SE EFTER | Der er huller, eller længden passer ikke. Originalen er gemt |
| INGEN VIDEO | Der er noget på disken, men ikke dvd-video |
| KOPIBESKYTTET | Købt film, sprunget over |
| FEJL | Se bemærkningen. Den rå kopi ligger i `.arbejde` og prøves igen næste gang |

## Fra terminalen

Samme program uden vindue. Skriv `q` og tryk Enter for at slutte.

```bash
cargo run --release
```

| Valg | Virkning |
|---|---|
| `--til MAPPE` | Læg videoerne et andet sted, fx på en ekstern harddisk |
| `--kun-mp4` | Slet originalen, når status er OK |
| `--en-disk` | Stop efter én disk |
| `--igen` | Kopiér også en disk, der allerede er taget |
| `--ridser MINUTTER` | Højeste tid på ridsede steder pr. disk (standard 15) |
| `--fra-fil FIL` | Brug en rå kopi i stedet for en disk |

## Udvikling

```bash
cargo test
```

Billeder af vinduet i alle tilstande, lagt i `target/billeder`:

```bash
cargo test --test ui -- --ignored
```
