# VCUE (`Video + CUE`)

[English](../../README.md) | [简体中文](README.zh-CN.md) | [हिन्दी](README.hi.md) | [Español](README.es.md) | [العربية](README.ar.md) | **Français** | [Português](README.pt.md) | [Bahasa Indonesia](README.id.md) | [Русский](README.ru.md) | [Deutsch](README.de.md) | [日本語](README.ja.md) | [Tiếng Việt](README.vi.md) | [한국어](README.ko.md)

**Atelier de production vidéo IA en un seul binaire 100% Rust (~20 Mio RSS typique, sans Electron ni WebView).**

Planifiez vos chapitres, verrouillez des feuilles de personnages multi-vues, validez le blocking caméra 3D, itérez sur les prises vidéo et réparations image par image, puis calez voix et BGM sur l'image finale et exportez des masters BT.709 avec sous-titres — dans une application native rapide et une CLI scriptable. Interface intégrée en **anglais** et **coréen** (`--lang en|ko`).

![Aperçu de VCUE](../assets/vcue-demo.gif)

*La lecture de démonstration utilise des séquences d'exemple 100 % synthétiques générées avec LTX-2.5.*

## Visionnage et revue sur une seule timeline

Relisez des chapitres complets avec formes d'onde **Voice** et **Music** synchronisées, script cliquable, vitesses (`1x`–`1/8x`), pas image par image et remarques attachées au contexte du plan.

![Onglet Watch avec formes d'onde voix et musique](../assets/vcue-watch.png)

## Blocking spatial 3D et contrôle des contraintes

Positionnez personnages, accessoires et caméras sur une scène 3D vue de dessus avant d'engager le GPU. Les contrôles en direct vérifient le contact au sol, le dégagement caméra, la règle des 180° et le regard, orientent vers la bonne vue de la feuille personnage et lancent si besoin des passes **Blender**.

![Blocking spatial 3D et vérifications géométriques](../assets/vcue-blocking.png)

## Audio de dialogue, ducking BGM et mixage final

Préparez les pistes voix et BGM à l'avance, puis ajustez-les et mixez-les sur le montage vidéo finalisé après la planification, la génération initiale et les revues itératives : filtrage des WAV, formes d'onde et niveau sonore par réplique, ducking BGM et silences, plus export de sous-titres `.srt` UTF-8.

![Onglet Audio avec formes d'onde et régions BGM](../assets/vcue-audio.png)

## Réparation ancrée par images en 4 étapes

Plutôt que de régénérer tout un plan pour quelques images abîmées, marquez l'intervalle défectueux (`M`), choisissez des images d'ancrage propres avant/après, régénérez uniquement le pont endommagé, vérifiez les raccords et adoptez la meilleure prise sans destruction.

![Onglet Video avec versions et réparation en 4 étapes](../assets/vcue-video.png)

## Démarrage rapide

```sh
vcue                                # Ouvrir l'application native
vcue --lang en                      # Choisir la langue de l'interface (en | ko)
vcue --root /path/to/project        # Ouvrir un espace de travail existant
vcue init-sample --out ./demo       # Créer un projet d'exemple autonome
vcue status --root ./demo           # Voir l'avancement et la mémoire
vcue v4-export --root ./demo        # Exporter les prises + audio mixé en MP4
vcue export-subtitles --root ./demo # Exporter les sous-titres UTF-8 .srt
vcue --help                         # Lister toutes les commandes CLI
```

## Compiler depuis les sources

Prérequis : **Rust** et `ffmpeg` dans le `PATH`.

```sh
cargo xtask check
cargo xtask test --stale --record
cargo build --release --bin vcue
```

## Soutien et licence

- **Sponsor :** [GitHub Sponsors](https://github.com/sponsors/abysslover)
- **Licence :** [MIT](../../LICENSE)
