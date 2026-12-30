# VCUE (`Video + CUE`)

[English](../../README.md) | [简体中文](README.zh-CN.md) | [हिन्दी](README.hi.md) | [Español](README.es.md) | [العربية](README.ar.md) | [Français](README.fr.md) | [Português](README.pt.md) | [Bahasa Indonesia](README.id.md) | [Русский](README.ru.md) | **Deutsch** | [日本語](README.ja.md) | [Tiếng Việt](README.vi.md) | [한국어](README.ko.md)

**Eine 100%-Rust-KI-Videoproduktions-Workbench als einzelne Binärdatei (~20 MiB RSS, ohne Electron oder WebView).**

Plane Kapitel, sperre 4-Ansichten-Charakterbögen, prüfe 3D-Kamera-Blocking, überarbeite Videotakes und Frame-Reparaturen iterativ, passe anschließend Sprache und BGM an den finalen Schnitt an und exportiere saubere BT.709-Master samt Untertiteln — alles in einer schnellen nativen Desktop-App und CLI. Integrierte UI auf **Englisch** und **Koreanisch** (`--lang en|ko`).

![VCUE Übersicht](../assets/vcue-demo.gif)

*Die Demo-Wiedergabe verwendet 100 % synthetisches Beispielmaterial, das mit LTX-2.5 erzeugt wurde.*

## Sichten & Prüfen auf einer Zeitleiste

Prüfe ganze Kapitel mit synchronisierten **Voice**- und **Music**-Wellenformen, anklickbarem Skript, Wiedergabegeschwindigkeit (`1x`–`1/8x`), Einzelbildschritten und kontextgebundenen Regie-Notizen.

![Watch-Tab mit synchronisierten Wellenformen](../assets/vcue-watch.png)

## 3D-Raum-Blocking & Live-Geometrieprüfung

Platziere Charaktere, Requisiten und Kameras vor dem GPU-Einsatz auf einer 3D-Draufsicht-Bühne. Live-Regeln prüfen Bodenkontakt, Kameraabstand, 180-Grad-Achse und Blickrichtung, ordnen automatisch die passende Charakteransicht zu und binden optional externe **Blender**-Pässe an.

![3D-Blocking und Live-Constraint-Gate](../assets/vcue-blocking.png)

## Dialog-Audio, BGM-Ducking & Final-Mix

Bereite Sprach- und BGM-Assets vorab vor und passe sie nach Planung, Erstgenerierung und iterativer Shot-Prüfung exakt an das finale Video an: WAV-Prüfung, Wellenform und Lautheit pro Zeile, BGM-Ducking mit Stille-Lücken sowie deterministischer UTF-8-`.srt`-Export.

![Audio-Tab mit Dialog-Wellenformen und BGM-Regionen](../assets/vcue-audio.png)

## 4-Schritte-Reparatur mit Frame-Ankern

Statt bei wenigen fehlerhaften Frames den ganzen Shot neu zu rendern, markiere den Defektbereich (`M`), wähle saubere Ankerframes davor und danach, regeneriere nur die Brücke, vergleiche die Übergänge und übernehme die beste Version nicht-destruktiv mit vollem Undo/Redo.

![Video-Tab mit Shot-Versionen und 4-Schritte-Reparatur](../assets/vcue-video.png)

## Schnellstart

```sh
vcue                                # Native Desktop-App starten
vcue --lang en                      # Mit fester UI-Sprache starten (en | ko)
vcue --root /path/to/project        # Bestehendes Projekt öffnen
vcue init-sample --out ./demo       # Eigenständiges Beispielprojekt anlegen
vcue status --root ./demo           # Fortschritt und RAM-Verbrauch prüfen
vcue v4-export --root ./demo        # Gewählte Takes + Mix als MP4 exportieren
vcue export-subtitles --root ./demo # Deterministische UTF-8-.srt exportieren
vcue --help                         # Alle CLI-Befehle anzeigen
```

## Aus dem Quellcode bauen

Voraussetzungen: **Rust**-Toolchain und `ffmpeg` im `PATH`.

```sh
cargo xtask check
cargo xtask test --stale --record
cargo build --release --bin vcue
```

## Unterstützung & Lizenz

- **Sponsor:** [GitHub Sponsors](https://github.com/sponsors/abysslover)
- **Lizenz:** [MIT](../../LICENSE)
