//! Unified VCUE CLI command registry (shared by CLI, daemon/agent, and native GUI).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSpec {
    pub id: String,
    pub summary: String,
    pub usage: String,
    pub layer_deps: Vec<String>,
}

fn spec(id: &str, summary: &str, usage: &str, deps: &[&str]) -> CommandSpec {
    CommandSpec {
        id: id.to_string(),
        summary: summary.to_string(),
        usage: usage.to_string(),
        layer_deps: deps.iter().map(|d| d.to_string()).collect(),
    }
}

pub fn all_commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "status",
            "Show chapter timeline progress, live <=100 MiB memguard RSS, and open review count",
            "vcue status [--root <dir>] [--json]",
            &["vcue-memguard", "vcue-model"],
        ),
        spec(
            "assets",
            "Inspect or validate Canon Asset Bible (4-view sheets, age stages, voices, chapter BGM)",
            "vcue assets [--root <dir>] [--json] [--dry-run]",
            &["vcue-model"],
        ),
        spec(
            "timeline",
            "Inspect, plan Audio-First micro-segments (17k+5 H3 / 4k+1 Wan), or run ripple sync",
            "vcue timeline [--root <dir>] [--ripple] [--audio-ms <ms>] [--grid h3|wan] [--demo] [--json]",
            &["vcue-model", "vcue-grid"],
        ),
        spec(
            "audio",
            "Analyze real WAV audio_silence_floor metrics, VAD silence gating, and BGM ducking",
            "vcue audio [--root <dir>] [--wav <path>|--input <path>|--self-test] [--json]",
            &["vcue-audio", "vcue-model"],
        ),
        spec(
            "block",
            "Route camera bone angles to 4-view sheets (0/-90/+90/180), CPU checks, and Blender MCP guard",
            "vcue block [--yaw <deg>] [--cam-x <m>] [--cam-z <m>] [--json]",
            &["vcue-block", "vcue-model"],
        ),
        spec(
            "splice",
            "Plan Genesis One-Take Frame-Anchored Repair and BT.709 PNG ledger ffmpeg pipe commands",
            "vcue splice [--root <dir>] [--segment <id>] [--defect-start <abs_f> --defect-end <abs_f> | --local-start <f> --local-end <f>] [--demo] [--json]",
            &["vcue-splice", "vcue-grid", "vcue-model"],
        ),
        spec(
            "job",
            "Inspect compute-env cluster GPU slots (enforcing Reserved Local LLM GPU guard) and job queue",
            "vcue job [--root <dir>] [--workload general|audio|video] [--demo] [--json]",
            &["vcue-job", "vcue-model"],
        ),
        spec(
            "check",
            "Run 2-axis/3-band contract checks across all 6 assembly failures and rank/fold review queue",
            "vcue check [--root <dir>] [--json]",
            &["vcue-check", "vcue-text", "vcue-audio", "vcue-splice"],
        ),
        spec(
            "doctor",
            "Verify <=100 MiB memguard budget, GPU 7 safety, Era 1 text lint, and workspace hygiene",
            "vcue doctor [--root <dir>] [--json]",
            &["vcue-memguard", "vcue-text", "vcue-job", "vcue-block"],
        ),
        spec(
            "import-director",
            "Import read-only 03_director episode into vcue_assets.json, vcue_timeline.json, and vcue_cluster.json",
            "vcue import-director --source <03_director_dir> --episode <id> --out <target_dir> [--json]",
            &["vcue-model", "vcue-grid", "vcue-block"],
        ),
        spec(
            "init-sample",
            "Generate CPU-only Genesis Ch09 v0.0.4 sample project with real MP4/WAV and candidate bridges",
            "vcue init-sample --out <dir> [--json]",
            &["vcue-model", "vcue-audio", "vcue-splice"],
        ),
        spec(
            "v4-export",
            "Export v0.0.4 chapter (or single Part) selected takes and mixed voice/BGM audio into BT.709 MP4",
            "vcue v4-export --root <dir> --out <mp4> [--mode final|draft] [--part <label>] [--overwrite] [--json]",
            &["vcue-model", "vcue-audio", "vcue-splice"],
        ),
        spec(
            "export-subtitles",
            "Export deterministic UTF-8 .srt subtitles (voiced + subtitle_only lines) for a chapter or single Part",
            "vcue export-subtitles --root <dir> --out <file.srt> [--part <label>] [--json] [--dry-run]",
            &["vcue-model", "vcue-audio"],
        ),
        spec(
            "v4-status",
            "Inspect v0.0.4 chapter shots, selected takes, stale impact, unapproved shots, and undo depth",
            "vcue v4-status --root <dir> [--json]",
            &["vcue-model"],
        ),
        spec(
            "import-v4",
            "Import 03_director episode directly into vcue.project/v4 with 3-tier classification and model catalog",
            "vcue import-v4 --director-root <dir> --episode <id> --out <dir> [--json] [--dry-run]",
            &["vcue-model", "vcue-job", "vcue-grid"],
        ),
        spec(
            "import-plan",
            "Import a structured Markdown chapter plan (.md) into a vcue.project/v4 workspace",
            "vcue import-plan --plan <path.md> --out <dir> [--json] [--dry-run]",
            &["vcue-model", "vcue-job"],
        ),
        spec(
            "import-take",
            "Import one shot MP4 or a directory of <shot_id>.mp4 takes non-destructively with undo history (--keep-selection appends without changing selection/approval; shots without a selected take stay unselected)",
            "vcue import-take --root <dir> (--shot <id> --video <file.mp4> | --dir <folder>) [--approve | --keep-selection] [--changed-only] [--json] [--dry-run]",
            &["vcue-model", "vcue-splice"],
        ),
        spec(
            "select-take",
            "Select an existing take for a shot with undo history while preserving approval state",
            "vcue select-take --root <dir> --shot <id> --take <id> [--json] [--dry-run]",
            &["vcue-model"],
        ),
        spec(
            "add-shot",
            "Insert a new shot into a v4 chapter (--before|--after <shot_id> or append) with undo history and dry-run shift preview",
            "vcue add-shot --root <dir> [--before <shot_id> | --after <shot_id>] [--id <shot_id>] [--title <text>] [--direction <text>] [--duration-frames <u32> | --duration-sec <f64>] [--tier standard|highlight|hero] [--act-label <text>] [--part-label <text>] [--no-first-frame] [--json] [--dry-run]",
            &["vcue-model"],
        ),
        spec(
            "add-set-ref",
            "Register one or batch 2D reference ground-truth images onto a SpatialSet with SHA-256 verification and undo history",
            "vcue add-set-ref [<workspace> | --root <dir>] --set <set_id> (--label <label> --image <path> [--id <ref_id>] [--notes <text>] | --from-json <manifest.json>) [--replace] [--dry-run] [--json]",
            &["vcue-model"],
        ),
        spec(
            "objects",
            "Manage canonical object assets (buildings, garments/cloth, props, sacred items, nature), master refs, locks, shot links, and generation requests",
            "vcue objects list|add|add-ref|request|lock|link-shot --root <dir> [options] [--dry-run] [--json]",
            &["vcue-model"],
        ),
        spec(
            "import-voice",
            "Import one voice WAV or a directory of line/shot WAVs non-destructively with undo history",
            "vcue import-voice --root <dir> (--line <id> --audio <file.wav> | --dir <folder>) [--changed-only] [--json] [--dry-run]",
            &["vcue-model", "vcue-audio"],
        ),
        spec(
            "import-bgm-plan",
            "Import a multi-piece shot-anchored BGM plan JSON into chapter.bgm_regions with undo history",
            "vcue import-bgm-plan --root <dir> --plan <bgm_pieces.json> [--json] [--dry-run]",
            &["vcue-model", "vcue-audio"],
        ),
        spec(
            "bgm-label",
            "Rename a chapter BGM candidate label non-destructively with undo history",
            "vcue bgm-label --root <dir> --id <cand_id> --label <new_label> [--json] [--dry-run]",
            &["vcue-model"],
        ),
        spec(
            "models-status",
            "Inspect vcue_models.json pluggable model catalog (7 stages x 3 tiers) and GPU lock status",
            "vcue models-status [--root <dir>] [--json] [--dry-run]",
            &["vcue-job", "vcue-model"],
        ),
        spec(
            "tier-plan",
            "Audit chapter 3-tier shot status and plan phased Draft/Standard/Highlight/Repair batches",
            "vcue tier-plan [--root <dir>] [--json] [--dry-run]",
            &["vcue-model", "vcue-job"],
        ),
        spec(
            "tier-set",
            "Promote or change a shot's target quality tier (draft|standard|highlight) with undo history",
            "vcue tier-set --shot <id> --tier draft|standard|highlight [--root <dir>] [--json] [--dry-run]",
            &["vcue-model"],
        ),
        spec(
            "run-stage",
            "Run a single pre-GPU pipeline stage (tts|bgm|sheet|keyframe|video|repair|prefilter) on mock|drop|comfyui",
            "vcue run-stage --stage tts|bgm|sheet|keyframe|video|repair|prefilter [--tier draft|standard|highlight] [--shot <id>] [--backend mock|drop|comfyui] [--root <dir>] [--json] [--dry-run]",
            &["vcue-model", "vcue-job", "vcue-audio", "vcue-splice"],
        ),
        spec(
            "batch-phase",
            "Execute a phased production batch (draft|standard|highlight|repair) across chapter shots",
            "vcue batch-phase --phase draft|standard|highlight|repair [--backend mock|drop|comfyui] [--limit <n>] [--shot <id>] [--root <dir>] [--json] [--dry-run]",
            &["vcue-model", "vcue-job", "vcue-audio", "vcue-splice"],
        ),
        spec(
            "prefilter",
            "Run CPU DSP audio pre-filter screening across voice lines and BGM plus external plugin status",
            "vcue prefilter [--shot <id>] [--root <dir>] [--json] [--dry-run]",
            &["vcue-audio", "vcue-model", "vcue-job"],
        ),
        spec(
            "remarks",
            "List, add, reply, or forward workspace director remarks to a configured Lico session",
            "vcue remarks --root <dir> [--since <seq|id|ts>] [--open-only] [--all|--prior] | --set-session <name> | --clear-session | --add <text> [--about video|voice|music] [--tab <t>] [--shot <id>] [--frame <n>] [--range-start <n> --range-end <n>] [--send-lico] | --reply <id> --text <reply> [--status done|open|wont_fix] [--about video|voice|music] | --resolve <id> | --carry-forward <id> [--json]",
            &["vcue-model"],
        ),
        spec(
            "live-gpu-shot",
            "Submit strictly ONE explicit user-confirmed live ComfyUI GPU job for a single shot",
            "vcue live-gpu-shot --root <dir> (--shot <id> [--tier draft|standard|highlight] [--prompt-file <path>] [--seed <n>] [--steps 4|8|20] [--width <w>] [--height <h>] [--first <img.png>] [--last <img.png>] [--ref <img.png>]... [--guide-video <mp4>] [--voice <wav>] [--node <id>] [--gpu <n>] [--guidance <path>] [--workflow-template <path>] [--max-wait-secs <n>] | --discard-active) --confirm-single-click [--json] [--dry-run]",
            &["vcue-model", "vcue-job", "vcue-splice"],
        ),
        spec(
            "live-gpu-still",
            "Generate/correct a single still image via Qwen-Image-Edit (or emit correction job JSON)",
            "vcue live-gpu-still --root <dir> ((--shot <id> | --out <png>) (--prompt-file <txt> | --change <text>) [--image <png>]... [--ref <png>]... [--no-set-ref] [--set-ref <id>]... [--no-object-ref] [--seed <n>] [--width <w>] [--height <h>] [--node <id>] [--gpu <n>] --confirm-single-click | --write-jobs <file.json> --spec <OUT|SRC|CHANGE|SEEDS>...) [--json] [--dry-run]",
            &["vcue-model", "vcue-job"],
        ),
        spec(
            "render-batch-queue",
            "Run a policy-capped sequential GPU batch queue (q.py/go.py) with skip-existing, flock portions, and crash resume",
            "vcue render-batch-queue --root <dir> --jobs <jobs.json>... [--node gpu1] [--machine gpu1|local|both] [--gpu 0] [--endpoint <url>] [--budget-secs 80] [--max-wait-secs <n>] [--json] [--dry-run]",
            &["vcue-model", "vcue-job", "vcue-splice"],
        ),
        spec(
            "rain-guide",
            "Generate a deterministic rain-streak motion guide MP4 (streaks.py) from a base video or still image",
            "vcue rain-guide --root <dir> (--base-video <mp4> | --base-image <png> --frames <n>) --out <guide.mp4> [--alpha 0.30] [--count 520] [--seed 7] [--width 672] [--height 384] [--json] [--dry-run]",
            &["vcue-splice"],
        ),
        spec(
            "assemble-segments",
            "Plan, emit jobs for, or stitch multi-segment shots (talk.py & parts.py family) with silent WAVs and full provenance",
            "vcue assemble-segments --root <dir> --mode detect-speech|emit-jobs|stitch [--plan <plan.json>] [--out <mp4>] [--out-jobs <jobs.json>] [--shot <id>] [--voice <wav> --frames <n>] [--json] [--dry-run]",
            &["vcue-model", "vcue-job", "vcue-audio", "vcue-splice"],
        ),
        spec(
            "probe-hardware",
            "Probe host/cluster GPUs via ncue json / nvidia-smi, rank load-balanced slots, and auto-bind pipeline stages",
            "vcue probe-hardware --root <dir> [--apply] [--dry-run] [--include-remote-ssh] [--json]",
            &["vcue-job", "vcue-model"],
        ),
        spec(
            "cluster",
            "Inspect or probe compute cluster nodes (vcue cluster probe) with fail-closed reserved GPU exclusion",
            "vcue cluster probe --root <dir> [--apply] [--dry-run] [--include-remote-ssh] [--json]",
            &["vcue-job", "vcue-model"],
        ),
        spec(
            "pipeline-advisor",
            "Run hardware auto-binding, list pending catalog proposals, and optionally emit/dispatch vcue-worker discovery spec",
            "vcue pipeline-advisor --root <dir> [--refresh] [--lico-session <name>] [--include-remote-ssh] [--dry-run] [--json]",
            &["vcue-job", "vcue-model"],
        ),
        spec(
            "catalog-update",
            "List, review, fail-closed apply, or SHA-256 verified rollback vcue_models.json catalog proposals",
            "vcue catalog-update list|review|apply|rollback --root <dir> [<proposal_id>] [--to <version_or_sha>] [--dry-run] [--json]",
            &["vcue-job", "vcue-model"],
        ),
        spec(
            "commands",
            "List all registered VCUE commands with usage and component dependencies",
            "vcue commands [--json]",
            &[],
        ),
    ]
}

pub fn find_command(id: &str) -> Option<CommandSpec> {
    all_commands().into_iter().find(|c| c.id == id)
}

pub fn format_command_help_text(spec: &CommandSpec) -> String {
    let mut out = format!(
        "vcue {} - {}\n{}\n\nUsage:\n  {}\n",
        env!("CARGO_PKG_VERSION"),
        spec.id,
        spec.summary,
        spec.usage
    );
    if spec.id == "import-take" {
        out.push_str("\nOptions:\n");
        out.push_str("  --shot <id> --video <file.mp4>  Import a single MP4 take for one shot\n");
        out.push_str("  --dir <folder>                  Bulk-import matching <shot_id>.mp4 clips from a directory\n");
        out.push_str("  --approve                       Select and approve the newly imported take (cannot combine with --keep-selection)\n");
        out.push_str("  --keep-selection                Append take(s) without changing each shot's selected or approved take;\n");
        out.push_str("                                  shots with no selected take remain unselected (None).\n");
        out.push_str("                                  Cannot be combined with --approve.\n");
        out.push_str("  --changed-only                  Skip shots whose currently selected take already matches the incoming SHA-256\n");
        out.push_str("                                  (with --keep-selection, compares against any existing take for that shot)\n");
        out.push_str("  --dry-run                       Print the planned import options without modifying any files\n");
        out.push_str("  --json                          Print structured JSON output\n");
    } else if spec.id == "add-shot" {
        out.push_str("\nOptions:\n");
        out.push_str("  --before <shot_id>       Insert immediately before <shot_id> (mutually exclusive with --after)\n");
        out.push_str("  --after <shot_id>        Insert immediately after <shot_id> (default: append at end)\n");
        out.push_str("  --id <shot_id>           Explicit unique shot ID (auto-allocated if omitted)\n");
        out.push_str("  --title <text>           Shot title (defaults to shot_id or 'Shot N')\n");
        out.push_str("  --direction <text>       Shot direction/notes (default: empty)\n");
        out.push_str("  --duration-frames <u32>  Shot duration in frames (mutually exclusive with --duration-sec)\n");
        out.push_str("  --duration-sec <f64>     Shot duration in seconds (default: 5s = fps*5)\n");
        out.push_str("  --tier <tier>            Quality tier: draft|standard|highlight|hero (default: standard)\n");
        out.push_str("  --act-label <text>       Optional act label\n");
        out.push_str("  --part-label <text>      Optional part label\n");
        out.push_str("  --no-first-frame         Mark shot as requiring no first-frame keyframe\n");
        out.push_str("  --dry-run                Preview insertion index and shifted subsequent shots without writing to disk\n");
        out.push_str("  --json                   Print structured JSON output\n");
    } else if spec.id == "add-set-ref" {
        out.push_str("\nOptions:\n");
        out.push_str("  <workspace> | --root <dir>  Target v4 workspace directory (defaults to cwd)\n");
        out.push_str("  --set <set_id>              Target SpatialSet ID in vcue_project.json\n");
        out.push_str("  --label <label>             Display label (e.g. 'F-동-낮') for single image mode\n");
        out.push_str("  --image <path>              PNG/JPG/WebP file path for single image mode\n");
        out.push_str("  --id <ref_id>               Optional unique reference ID (auto-derived if omitted)\n");
        out.push_str("  --notes <text>              Optional notes for single image mode\n");
        out.push_str("  --from-json <manifest.json> Batch import JSON array of {id?, label, image|path, notes?}\n");
        out.push_str("  --replace                   Update existing reference image(s) matching the same id\n");
        out.push_str("  --dry-run                   Validate and preview planned additions without writing to disk\n");
        out.push_str("  --json                      Print structured JSON output\n");
    } else if spec.id == "objects" {
        out.push_str("\nActions:\n");
        out.push_str("  list                               List canonical objects (optional --category <cat>)\n");
        out.push_str("  add --name <text>                  Create a canonical object (--category building|garment_cloth|prop|sacred|nature)\n");
        out.push_str("  add-ref --id <obj> --label <l> --image <p>  Copy and SHA-256 verify a master reference image\n");
        out.push_str("  request --id <obj>                 Emit a generation job JSON under work/object_requests/\n");
        out.push_str("  lock --id <obj> [--unlock]         Toggle or set canonical lock state\n");
        out.push_str("  link-shot --id <obj> --shot <sid> [--unlink]  Link or unlink a shot\n");
    } else if spec.id == "probe-hardware" || spec.id == "cluster" {
        out.push_str("\nOptions:\n");
        out.push_str("  --root <dir>            Target workspace directory (defaults to cwd)\n");
        out.push_str("  --apply                 Persist probed_vram_gib / hardware_tier into vcue_cluster.json (preserves reserved_gpus)\n");
        out.push_str("  --include-remote-ssh    Allow ncue json to probe configured remote SSH nodes\n");
        out.push_str("  --dry-run               Preview probed hardware binding without writing vcue_cluster.json\n");
        out.push_str("  --json                  Print structured JSON output\n");
    } else if spec.id == "pipeline-advisor" {
        out.push_str("\nOptions:\n");
        out.push_str("  --root <dir>            Target workspace directory (defaults to cwd)\n");
        out.push_str("  --refresh               Build and persist read-only vcue-worker discovery spec (.vcue/catalog-proposals/_last_discovery_spec.json)\n");
        out.push_str("  --lico-session <name>   Optional Lico session to dispatch the read-only discovery prompt on --refresh\n");
        out.push_str("  --include-remote-ssh    Allow ncue json to probe configured remote SSH nodes\n");
        out.push_str("  --dry-run               Preview advisor report and discovery spec without writing files or dispatching\n");
        out.push_str("  --json                  Print structured JSON output\n");
    } else if spec.id == "catalog-update" {
        out.push_str("\nActions:\n");
        out.push_str("  list                                       List pending proposals in .vcue/catalog-proposals/\n");
        out.push_str("  review <proposal_id>                       Validate proposal, show field diffs, VRAM warnings, and Lico decision card\n");
        out.push_str("  apply <proposal_id> [--dry-run]            Fail-closed validate, archive current catalog, and apply atomically\n");
        out.push_str("  rollback [--to <ver_or_sha>] [--dry-run]   SHA-256 verify archive and restore previous vcue_models.json atomically\n");
    }
    out
}

pub fn format_help_text() -> String {
    let cmds = all_commands();
    let mut out = format!(
        "vcue {} - 100% Rust AI Video Production Workbench ({} commands)\n",
        env!("CARGO_PKG_VERSION"),
        cmds.len()
    );
    out.push_str("Usage:\n");
    out.push_str(
        "  vcue [--foreground]                    Launch native desktop workbench GUI (detached by default)\n",
    );
    out.push_str("  vcue --render-frame <path.png> [--tab 0..7]  Render offscreen GUI frame PNG + RSS\n");
    out.push_str("  vcue <command> [options]               Run headless CLI command\n\n");
    out.push_str("Global flags: --json  --dry-run  --root <dir>  --version  --help\n\n");
    out.push_str("Commands:\n");
    for c in &cmds {
        out.push_str(&format!("  {:<12} {}\n", c.id, c.summary));
    }
    out
}
