# VCUE (`Video + CUE`)

[English](../../README.md) | [简体中文](README.zh-CN.md) | [हिन्दी](README.hi.md) | [Español](README.es.md) | [العربية](README.ar.md) | [Français](README.fr.md) | **Português** | [Bahasa Indonesia](README.id.md) | [Русский](README.ru.md) | [Deutsch](README.de.md) | [日本語](README.ja.md) | [Tiếng Việt](README.vi.md) | [한국어](README.ko.md)

**Bancada de produção de vídeo com IA em um único binário 100% Rust (~20 MiB RSS típico, sem Electron nem WebView).**

Planeje capítulos, trave folhas de personagens multi-ângulo, valide o blocking 3D de câmera, itere nos takes iniciais e reparos quadro a quadro, e depois ajuste voz e trilha ao vídeo finalizado para exportar masters BT.709 com legendas — tudo em um app nativo rápido e CLI automatizável. Interface integrada em **inglês** e **coreano** (`--lang en|ko`).

![Visão geral do VCUE](../assets/vcue-demo.gif)

*A reprodução de demonstração usa filmagens de exemplo 100% sintéticas geradas com LTX-2.5.*

## Assista e revise em uma só linha do tempo

Revise capítulos completos com formas de onda sincronizadas de **Voice** e **Music**, roteiro clicável, controle de velocidade (`1x`–`1/8x`), avanço quadro a quadro e observações de direção vinculadas ao contexto.

![Aba Watch com formas de onda sincronizadas](../assets/vcue-watch.png)

## Blocking espacial 3D e validação de restrições

Posicione personagens, objetos e câmeras em um palco 3D de topo antes de gastar GPU. Verificações em tempo real validam contato com o solo, distância da câmera, eixo de 180° e direção do olhar, direcionam automaticamente a vista correta da folha de personagem e integram passes externos do **Blender**.

![Blocking espacial 3D e verificação ao vivo](../assets/vcue-blocking.png)

## Áudio de diálogos, BGM ducking e mixagem final

Prepare os arquivos de voz e BGM com antecedência e encaixe-os na edição final após o planejamento, geração inicial e revisões iterativas dos planos: inspeção de WAVs, formas de onda e loudness por fala, ducking de BGM com pausas de silêncio e exportação de legendas `.srt` UTF-8.

![Aba Audio com ondas de diálogo e regiões de BGM](../assets/vcue-audio.png)

## Reparo ancorado por quadros em 4 etapas

Em vez de regerar um plano inteiro por poucos quadros com falha, marque o trecho defeituoso (`M`), escolha quadros-âncora limpos antes e depois, regere apenas a ponte danificada, compare as emendas e adote o melhor take sem perda (com Undo/Redo completo).

![Aba Video com versões e reparo em 4 etapas](../assets/vcue-video.png)

## Início rápido

```sh
vcue                                # Abrir a bancada nativa
vcue --lang en                      # Definir idioma da interface (en | ko)
vcue --root /path/to/project        # Abrir um workspace existente
vcue init-sample --out ./demo       # Criar um projeto de exemplo
vcue status --root ./demo           # Ver progresso e uso de memória
vcue v4-export --root ./demo        # Exportar takes + áudio mixado para MP4
vcue export-subtitles --root ./demo # Exportar legendas UTF-8 .srt
vcue --help                         # Listar todos os comandos CLI
```

## Compilar a partir do código-fonte

Pré-requisitos: **Rust** e `ffmpeg` no `PATH`.

```sh
cargo xtask check
cargo xtask test --stale --record
cargo build --release --bin vcue
```

## Apoio e licença

- **Patrocinar:** [GitHub Sponsors](https://github.com/sponsors/abysslover)
- **Licença:** [MIT](../../LICENSE)
