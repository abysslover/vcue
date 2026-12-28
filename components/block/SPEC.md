# vcue-block 0.0.1

Layer 1 blocking and 4-view camera routing component for VCUE.

## Contract

1. **4-View Camera-Bone Angle Router (`router`)**:
   - Canonical angles relative to character forward (`+Z` at `yaw_deg = 0`): `Front0` (`0` deg), `LeftPlus90` (`+90` deg), `RightMinus90` (`-90` deg), `Back180` (`180` deg).
   - Given character position, facing vector (or `yaw_deg`), and camera position, computes horizontal dot products with the 4 canonical local axes.
   - Selects the primary closest canonical view and, when the camera falls in a 3/4 oblique zone (within `15..75` deg of an axis), selects the secondary adjacent view with normalized blend weights (`primary_weight + secondary_weight == 1.0`).
   - Resolves the selected canonical view(s) directly to asset paths from a `vcue-model` 4-view sheet.
2. **Blender MCP Loopback TCP Client (`blender_mcp`)**:
   - Supports both wire protocols over a loopback `127.0.0.1` / `[::1]` TCP socket (`BlenderWireProtocol`):
     - `JsonRpc2` (default): newline-delimited JSON-RPC 2.0 (`BlenderMcpClient::new`).
     - `AhujasidNative`: exact `ahujasid__mcp-for-blender` addon TCP wire format (`BlenderMcpClient::new_with_protocol` / `with_protocol`) — request `{"type": "<command>", "params": {...}}`, response `{"status": "success", "result": ...}` or `{"status": "error", "message": "..."}` parsed incrementally without requiring a trailing newline.
   - Strictly allow-lists deterministic high-level commands (`GetAddonInfo`, `GetSceneInfo`, `GetObjectInfo`, `GetViewportScreenshot`, `PlaceMannequin`, `SetCamera`, `SetSun`, `RenderBlockingPass`, `QueryObjectBounds`).
   - Explicitly rejects raw code execution tool names (`execute_blender_code`, `execute_code`, `exec`, `eval`, `python`, `run_script`, `shell`) client-side before opening any socket, and refuses non-loopback network addresses.
3. **Zero-Blender CPU 3D Blocking Fallback (`cpu_fallback`)**:
   - Right-handed world coordinates (`+X` East, `+Y` Up, `+Z` South, `yaw_deg = 0` faces `+Z`, 24mm vertical sensor `2 * atan(12 / f)`).
   - Evaluates speaker/story face height ratio, gaze alignment and screen-space left/right direction, 180-degree line-of-action compliance, doorway passage clearance (`body_width + 0.20 m`, `height + 0.05 m`), hidden-volume ray occlusion through openings (0 visible samples required), camera solid clearance (`>= 0.20 m`), ground contact (`<= 0.02 m`), and 42-degree anti-solar rainbow arc projection.
4. **Budgets**: `<= 100 MiB` RSS, `<= 15 s` contract tests, zero `unsafe`, zero non-loopback network calls.
