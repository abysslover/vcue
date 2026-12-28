//! Hollow-room and doorway-cutout architecture expansion for parametric Blender blocking scenes.

use crate::blender_spec::BlenderSetElement;

const MIN_WALL_SLICE_M: f32 = 0.02;
const DOORWAY_BORDER_MARGIN_M: f32 = 0.45;
const DOORWAY_WALL_Z_TOL_M: f32 = 0.38;

#[derive(Debug, Clone, Copy)]
struct LocalBox {
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    z0: f32,
    z1: f32,
}

impl LocalBox {
    fn width_x(&self) -> f32 {
        self.x1 - self.x0
    }
    fn height_y(&self) -> f32 {
        self.y1 - self.y0
    }
    fn depth_z(&self) -> f32 {
        self.z1 - self.z0
    }
    fn overlaps_y(&self, other: &LocalBox) -> bool {
        self.y1 > other.y0 + MIN_WALL_SLICE_M && self.y0 < other.y1 - MIN_WALL_SLICE_M
    }
    fn near_xz(&self, other: &LocalBox, margin: f32) -> bool {
        self.x0 <= other.x1 + margin
            && self.x1 >= other.x0 - margin
            && self.z0 <= other.z1 + margin
            && self.z1 >= other.z0 - margin
    }
}

fn is_doorway_kind(kind: &str) -> bool {
    matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "doorway" | "door" | "opening" | "arch"
    )
}

fn is_gable_roof_el(el: &BlenderSetElement) -> bool {
    el.kind.trim().eq_ignore_ascii_case("gable_roof")
        || el.id.to_ascii_lowercase().contains("gable")
}

fn is_enclosure_kind(kind: &str) -> bool {
    matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "shelter" | "building" | "structure" | "architecture" | "house" | "hut" | "tent" | "room"
    )
}

fn is_wall_kind(kind: &str) -> bool {
    matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "wall" | "architecture" | "structure" | "shelter" | "building" | "tent"
    )
}

/// Transform a doorway element into the local space of `host` (origin at `host.position`,
/// rotated by `-host.yaw_deg` around Y).
fn doorway_in_host_local(door: &BlenderSetElement, host: &BlenderSetElement) -> LocalBox {
    let dx = door.position[0] - host.position[0];
    let dy = door.position[1] - host.position[1];
    let dz = door.position[2] - host.position[2];
    let rad = (-host.yaw_deg).to_radians();
    let (s, c) = rad.sin_cos();
    let lx = dx * c + dz * s;
    let lz = -dx * s + dz * c;

    let rel_yaw = (door.yaw_deg - host.yaw_deg).to_radians();
    let rc = rel_yaw.cos().abs();
    let rs = rel_yaw.sin().abs();
    let dsx = door.size[0].abs();
    let dsy = door.size[1].abs();
    let dsz = door.size[2].abs();
    let hx = 0.5 * (rc * dsx + rs * dsz);
    let hz = 0.5 * (rs * dsx + rc * dsz);
    LocalBox {
        x0: lx - hx,
        x1: lx + hx,
        y0: dy,
        y1: dy + dsy,
        z0: lz - hz,
        z1: lz + hz,
    }
}

/// Convert a local sub-box back into a world-space `BlenderSetElement` inheriting `host`'s yaw.
fn local_box_to_world_element(
    host: &BlenderSetElement,
    suffix: &str,
    b: LocalBox,
) -> BlenderSetElement {
    let lcx = 0.5 * (b.x0 + b.x1);
    let lcz = 0.5 * (b.z0 + b.z1);
    let rad = host.yaw_deg.to_radians();
    let (s, c) = rad.sin_cos();
    let wx = host.position[0] + (lcx * c + lcz * s);
    let wz = host.position[2] + (-lcx * s + lcz * c);
    let wy = host.position[1] + b.y0;
    BlenderSetElement {
        id: format!("{}_{}", host.id, suffix),
        name: format!("{} ({})", host.name, suffix),
        kind: "wall".to_string(),
        position: [wx, wy, wz],
        size: [b.width_x(), b.height_y(), b.depth_z()],
        yaw_deg: host.yaw_deg,
        is_hidden_volume: false,
    }
}

/// Split an axis-aligned wall panel around every overlapping/bordering doorway,
/// producing left jamb, right jamb, lintel header above opening, and sill (if raised).
fn split_wall_around_doorways(panel: LocalBox, doors: &[LocalBox]) -> Vec<LocalBox> {
    let along_x = panel.width_x() >= panel.depth_z();
    let mut pieces = vec![panel];

    for door in doors {
        let mut next = Vec::with_capacity(pieces.len() + 3);
        for p in pieces {
            let perp_near = if along_x {
                door.z0 <= p.z1 + DOORWAY_WALL_Z_TOL_M && door.z1 >= p.z0 - DOORWAY_WALL_Z_TOL_M
            } else {
                door.x0 <= p.x1 + DOORWAY_WALL_Z_TOL_M && door.x1 >= p.x0 - DOORWAY_WALL_Z_TOL_M
            };
            if !perp_near {
                next.push(p);
                continue;
            }
            let oy0 = p.y0.max(door.y0);
            let oy1 = p.y1.min(door.y1);
            if oy1 - oy0 <= MIN_WALL_SLICE_M {
                next.push(p);
                continue;
            }
            if along_x {
                let ox0 = p.x0.max(door.x0);
                let ox1 = p.x1.min(door.x1);
                if ox1 - ox0 <= MIN_WALL_SLICE_M {
                    next.push(p);
                    continue;
                }
                if ox0 - p.x0 > MIN_WALL_SLICE_M {
                    next.push(LocalBox { x1: ox0, ..p });
                }
                if p.x1 - ox1 > MIN_WALL_SLICE_M {
                    next.push(LocalBox { x0: ox1, ..p });
                }
                if p.y1 - oy1 > MIN_WALL_SLICE_M {
                    next.push(LocalBox {
                        x0: ox0,
                        x1: ox1,
                        y0: oy1,
                        ..p
                    });
                }
                if oy0 - p.y0 > MIN_WALL_SLICE_M {
                    next.push(LocalBox {
                        x0: ox0,
                        x1: ox1,
                        y1: oy0,
                        ..p
                    });
                }
            } else {
                let oz0 = p.z0.max(door.z0);
                let oz1 = p.z1.min(door.z1);
                if oz1 - oz0 <= MIN_WALL_SLICE_M {
                    next.push(p);
                    continue;
                }
                if oz0 - p.z0 > MIN_WALL_SLICE_M {
                    next.push(LocalBox { z1: oz0, ..p });
                }
                if p.z1 - oz1 > MIN_WALL_SLICE_M {
                    next.push(LocalBox { z0: oz1, ..p });
                }
                if p.y1 - oy1 > MIN_WALL_SLICE_M {
                    next.push(LocalBox {
                        z0: oz0,
                        z1: oz1,
                        y0: oy1,
                        ..p
                    });
                }
                if oy0 - p.y0 > MIN_WALL_SLICE_M {
                    next.push(LocalBox {
                        z0: oz0,
                        z1: oz1,
                        y1: oy0,
                        ..p
                    });
                }
            }
        }
        pieces = next;
    }
    pieces
}

/// Expand any building/shelter enclosure or standalone wall overlapping/bordering a `Doorway`
/// into a hollow room (floor, roof/ceiling, back/left/right walls, and doorway-split front wall
/// with left jamb, right jamb, and lintel header) so cameras inside the room can look cleanly
/// out through the open doorway. Gable roofs are preserved untouched for true pitched rendering.
pub fn expand_hollow_architecture(
    elements: &[BlenderSetElement],
    ground_y: f32,
) -> Vec<BlenderSetElement> {
    let doorways: Vec<&BlenderSetElement> = elements
        .iter()
        .filter(|e| !e.is_hidden_volume && is_doorway_kind(&e.kind))
        .collect();
    if doorways.is_empty() {
        return elements.to_vec();
    }

    let mut out = Vec::with_capacity(elements.len() + 8);
    for el in elements {
        if el.is_hidden_volume || is_doorway_kind(&el.kind) || is_gable_roof_el(el) {
            out.push(el.clone());
            continue;
        }
        let sx = el.size[0].abs();
        let sy = el.size[1].abs();
        let sz = el.size[2].abs();
        let host_local = LocalBox {
            x0: -0.5 * sx,
            x1: 0.5 * sx,
            y0: 0.0,
            y1: sy,
            z0: -0.5 * sz,
            z1: 0.5 * sz,
        };
        let local_doors: Vec<LocalBox> = doorways
            .iter()
            .map(|d| doorway_in_host_local(d, el))
            .filter(|db| host_local.overlaps_y(db) && host_local.near_xz(db, DOORWAY_BORDER_MARGIN_M))
            .collect();

        if local_doors.is_empty() {
            out.push(el.clone());
            continue;
        }

        if is_enclosure_kind(&el.kind) && sx >= 1.5 && sz >= 1.5 && sy >= 1.2 {
            let t = (sx.min(sz) * 0.12).clamp(0.14, 0.24);
            let floor_t = if el.position[1] <= ground_y + 0.15 {
                (sy * 0.04).clamp(0.05, 0.08)
            } else {
                0.0
            };
            let roof_t = t.min(sy * 0.15).max(0.08);
            if floor_t > 0.0 {
                let floor = LocalBox {
                    y0: 0.0,
                    y1: floor_t,
                    ..host_local
                };
                out.push(local_box_to_world_element(el, "floor", floor));
            }
            let roof = LocalBox {
                y0: sy - roof_t,
                y1: sy,
                ..host_local
            };
            out.push(local_box_to_world_element(el, "roof", roof));

            let wy0 = floor_t;
            let wy1 = (sy - roof_t).max(wy0 + 0.1);
            let walls = [
                (
                    "south",
                    LocalBox {
                        x0: host_local.x0,
                        x1: host_local.x1,
                        y0: wy0,
                        y1: wy1,
                        z0: host_local.z1 - t,
                        z1: host_local.z1,
                    },
                ),
                (
                    "north",
                    LocalBox {
                        x0: host_local.x0,
                        x1: host_local.x1,
                        y0: wy0,
                        y1: wy1,
                        z0: host_local.z0,
                        z1: host_local.z0 + t,
                    },
                ),
                (
                    "west",
                    LocalBox {
                        x0: host_local.x0,
                        x1: host_local.x0 + t,
                        y0: wy0,
                        y1: wy1,
                        z0: host_local.z0 + t,
                        z1: host_local.z1 - t,
                    },
                ),
                (
                    "east",
                    LocalBox {
                        x0: host_local.x1 - t,
                        x1: host_local.x1,
                        y0: wy0,
                        y1: wy1,
                        z0: host_local.z0 + t,
                        z1: host_local.z1 - t,
                    },
                ),
            ];
            for (tag, wall_box) in walls {
                let pieces = split_wall_around_doorways(wall_box, &local_doors);
                for (i, piece) in pieces.into_iter().enumerate() {
                    let sfx = if i == 0 {
                        format!("wall_{tag}")
                    } else {
                        format!("wall_{tag}_{i}")
                    };
                    out.push(local_box_to_world_element(el, &sfx, piece));
                }
            }
        } else if is_wall_kind(&el.kind) {
            let pieces = split_wall_around_doorways(host_local, &local_doors);
            for (i, piece) in pieces.into_iter().enumerate() {
                out.push(local_box_to_world_element(el, &format!("seg_{i}"), piece));
            }
        } else {
            out.push(el.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_el(id: &str, kind: &str, pos: [f32; 3], size: [f32; 3]) -> BlenderSetElement {
        BlenderSetElement {
            id: id.to_string(),
            name: id.to_string(),
            kind: kind.to_string(),
            position: pos,
            size,
            yaw_deg: 0.0,
            is_hidden_volume: false,
        }
    }

    fn point_inside(el: &BlenderSetElement, p: [f32; 3]) -> bool {
        let hx = el.size[0].abs() * 0.5;
        let hz = el.size[2].abs() * 0.5;
        p[0] > el.position[0] - hx + 1e-3
            && p[0] < el.position[0] + hx - 1e-3
            && p[1] > el.position[1] + 1e-3
            && p[1] < el.position[1] + el.size[1].abs() - 1e-3
            && p[2] > el.position[2] - hz + 1e-3
            && p[2] < el.position[2] + hz - 1e-3
    }

    #[test]
    fn shelter_with_south_doorway_becomes_hollow_with_open_door_hole() {
        let elements = vec![
            sample_el("shelter_main", "shelter", [0.0, 0.0, -2.5], [5.0, 3.0, 5.0]),
            sample_el("door_south", "doorway", [0.0, 0.0, 0.0], [1.6, 1.8, 0.25]),
        ];
        let expanded = expand_hollow_architecture(&elements, 0.0);
        assert!(expanded.len() >= 9, "got {} elements: {expanded:#?}", expanded.len());
        let solids: Vec<&BlenderSetElement> = expanded
            .iter()
            .filter(|e| !is_doorway_kind(&e.kind))
            .collect();
        assert!(!solids.iter().any(|s| point_inside(s, [0.0, 1.4, -2.8])));
        for z in [-0.2, -0.1, 0.0, 0.1] {
            assert!(!solids.iter().any(|s| point_inside(s, [0.0, 1.3, z])));
        }
        assert!(solids.iter().any(|s| point_inside(s, [-1.8, 1.2, -0.1])));
        assert!(solids.iter().any(|s| point_inside(s, [1.8, 1.2, -0.1])));
        assert!(solids.iter().any(|s| point_inside(s, [0.0, 2.3, -0.1])));
    }

    #[test]
    fn standalone_wall_splits_cleanly_around_doorway() {
        let elements = vec![
            sample_el("front_wall", "wall", [0.0, 0.0, 0.0], [5.0, 2.6, 0.24]),
            sample_el("door_01", "doorway", [0.0, 0.0, 0.0], [1.6, 1.8, 0.30]),
        ];
        let expanded = expand_hollow_architecture(&elements, 0.0);
        let wall_segs: Vec<&BlenderSetElement> = expanded
            .iter()
            .filter(|e| e.id.starts_with("front_wall_"))
            .collect();
        assert_eq!(wall_segs.len(), 3, "expected left jamb + right jamb + lintel");
        assert!(!wall_segs.iter().any(|s| point_inside(s, [0.0, 1.0, 0.0])));
        assert!(wall_segs.iter().any(|s| point_inside(s, [0.0, 2.2, 0.0])));
    }

    #[test]
    fn gable_roof_is_preserved_not_expanded_as_box_enclosure() {
        let elements = vec![
            sample_el("reed_roof_gable", "gable_roof", [0.0, 0.5, -2.5], [5.4, 2.5, 5.4]),
            sample_el("door", "doorway", [0.0, 0.0, 0.0], [1.6, 1.8, 0.25]),
        ];
        let expanded = expand_hollow_architecture(&elements, 0.0);
        assert_eq!(expanded.len(), 2);
        assert_eq!(expanded[0].kind, "gable_roof");
    }
}
