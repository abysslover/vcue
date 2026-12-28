pub mod blender_cli;
pub mod blender_hollow;
pub mod blender_mcp;
pub mod blender_script;
pub mod blender_script_geom;
pub mod blender_spec;
pub mod cpu_fallback;
pub mod router;
pub mod spatial_eval;

pub use blender_cli::{
    build_and_render_blender_passes, build_and_render_blender_passes_with_end,
    derive_end_pass_path, find_blender_bin, launch_blender_gui, render_passes_from_existing_blend,
    render_passes_from_existing_blend_with_end,
};
pub use blender_hollow::expand_hollow_architecture;
pub use blender_mcp::{
    validate_method_allowed, AhujasidRequest, AhujasidResponse, BlenderCommand, BlenderMcpClient,
    BlenderMcpError, BlenderWireProtocol, JsonRpcError, JsonRpcRequest, JsonRpcResponse,
    RenderPassKind,
};
pub use blender_spec::{
    derive_layout_path, BlenderBinaryInfo, BlenderCharacter, BlenderLayoutReport,
    BlenderPassArtifacts, BlenderPersonLayout, BlenderProp, BlenderSceneSpec, BlenderSetElement,
};
pub use cpu_fallback::{
    check_camera_clearance, check_ground_contact, check_passage_clearance, check_rainbow_arc,
    count_visible_hidden_volume_samples, face_height_ratio, screen_gaze_direction, sun_dir,
    yaw_to_azimuth, yaw_to_forward, Box3f, Vec3f, RAINBOW_HALF_ANGLE_DEG, SENSOR_HEIGHT_MM,
};
pub use router::{
    route_camera_by_yaw, route_camera_to_canonical_views, select_character_sheet_refs,
    RoutedViewRef, ViewRouteDecision,
};
pub use spatial_eval::{
    evaluate_spatial_blocking, RoutedCharacterView, SpatialEvalCheck, SpatialEvalReport,
};
