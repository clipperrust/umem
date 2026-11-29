//! Audit the input assembler without loading resource payloads or a GPU.

use std::collections::HashMap;
use std::fmt::Write as _;

use anyhow::{Context, Result};

use super::wire::{Cmd, Desc, Frame, MISSING, NONE, Va};
use crate::geometry::index_read;

#[derive(Default)]
struct Audit {
    indexed: u64,
    nonindexed: u64,
    mesh: u64,
    indirect: u64,
    indirect_mesh: u64,
    valid_indices: u64,
    issues: u64,
    missing_lists: u64,
    examples: Vec<String>,
    index_view_bytes: u64,
    index_read_bytes: u64,
}

impl Audit {
    fn issue(&mut self, list: u32, command: usize, message: &str) {
        self.issues += 1;
        if self.examples.len() < 12 {
            self.examples
                .push(format!("  List {list}, command {command}: {message}"));
        }
    }

    fn report(&self) -> String {
        let mut out = format!(
            "Submitted geometry commands\n  Direct indexed: {}, direct non-indexed: {}, mesh dispatches: {}, indirect calls: {} (mesh: {})\n  Checked direct indexed ranges: {}; binding and range issues: {}; missing list references: {}\n  Index requests before coalescing: {} bytes for whole views, {} bytes for draw ranges\n",
            self.indexed,
            self.nonindexed,
            self.mesh,
            self.indirect,
            self.indirect_mesh,
            self.valid_indices,
            self.issues,
            self.missing_lists,
            self.index_view_bytes,
            self.index_read_bytes,
        );
        for example in &self.examples {
            let _ = writeln!(out, "{example}");
        }
        out.push_str("Checks cover recorded command metadata. Indirect argument values, index values, shader output, and rendered pixels require replay or a live run.\n");
        out
    }
}

fn check_view(
    resources: &HashMap<u32, &Desc>,
    va: &Va,
    view_size: u64,
) -> Result<u64, &'static str> {
    let (res, offset) = match va {
        Va::At { res, offset } => (*res, *offset),
        Va::Null {} => return Err("buffer view has a null address"),
        Va::Unknown { .. } => return Err("buffer address was unresolved by the recorder"),
    };
    let resource = resources
        .get(&res)
        .ok_or("buffer resource is absent from the capture")?;
    const BUFFER: i32 = 1;
    if resource.dimension != BUFFER {
        return Err("buffer view refers to a texture");
    }
    if offset
        .checked_add(view_size)
        .is_none_or(|end| end > resource.width)
    {
        return Err("buffer view extends past its resource");
    }
    Ok(offset)
}

fn audit(frame: &Frame) -> Result<Audit> {
    let resources: HashMap<_, _> = frame
        .resources
        .iter()
        .map(|res| (res.id, &res.desc))
        .collect();
    let signatures: HashMap<_, _> = frame.signatures.iter().map(|sig| (sig.id, sig)).collect();
    let mut out = Audit::default();
    for submit in &frame.submits {
        for &list_id in &submit.lists {
            if list_id == MISSING {
                out.missing_lists += 1;
                continue;
            }
            let list = frame
                .lists
                .get(list_id as usize)
                .with_context(|| format!("missing list {list_id}"))?;
            let commands =
                Cmd::all(&list.commands.0).with_context(|| format!("reading list {list_id}"))?;
            let mut index_view = None;
            for (op, command) in commands.iter().enumerate() {
                match command {
                    Cmd::IndexBuffer { view } => index_view = view.as_ref(),
                    Cmd::VertexBuffers {
                        start,
                        count,
                        views,
                    } => {
                        if start.checked_add(*count).is_none_or(|end| end > 32)
                            || views
                                .as_ref()
                                .is_some_and(|views| views.len() != *count as usize)
                        {
                            out.issue(
                                list_id,
                                op,
                                "vertex binding covers invalid slots or view count",
                            );
                        }
                        for (va, size, _) in views.iter().flatten() {
                            if *size != 0
                                && let Err(error) = check_view(&resources, va, u64::from(*size))
                            {
                                out.issue(list_id, op, error);
                            }
                        }
                    }
                    Cmd::DrawIndexed {
                        indices,
                        instances,
                        first,
                        ..
                    } => {
                        out.indexed += 1;
                        if *indices == 0 || *instances == 0 {
                            continue;
                        }
                        let Some((va, size, format)) = index_view else {
                            out.issue(list_id, op, "indexed draw has no index view in this list");
                            continue;
                        };
                        let offset = match check_view(&resources, va, u64::from(*size)) {
                            Ok(offset) => offset,
                            Err(error) => {
                                out.issue(list_id, op, error);
                                continue;
                            }
                        };
                        match index_read(offset, *size, *format as u32, *first, *indices) {
                            Ok(range) => {
                                out.valid_indices += 1;
                                out.index_view_bytes += u64::from(*size);
                                out.index_read_bytes += range.end - range.start;
                            }
                            Err(error) => out.issue(
                                list_id,
                                op,
                                &format!("invalid indexed draw range ({error:?})"),
                            ),
                        }
                    }
                    Cmd::Draw { .. } => out.nonindexed += 1,
                    Cmd::DispatchMesh { .. } => out.mesh += 1,
                    Cmd::Indirect {
                        signature,
                        most,
                        args,
                        at,
                        count,
                        count_at,
                    } => {
                        out.indirect += 1;
                        let Some(sig) = signatures.get(signature) else {
                            index_view = None;
                            out.issue(list_id, op, "indirect signature is absent from the capture");
                            continue;
                        };
                        const INDEX_BUFFER_VIEW: u32 = 4;
                        const DISPATCH_MESH: u32 = 10;
                        if sig.args.iter().any(|arg| arg[0] == INDEX_BUFFER_VIEW) {
                            // ExecuteIndirect clears the index binding when the signature sets it.
                            index_view = None;
                        }
                        if sig.args.iter().any(|arg| arg[0] == DISPATCH_MESH) {
                            out.indirect_mesh += 1;
                        }
                        if !at.is_multiple_of(4) || sig.stride == 0 || !sig.stride.is_multiple_of(4)
                        {
                            out.issue(list_id, op, "indirect argument offset or stride is invalid");
                        } else if let Err(error) = check_view(
                            &resources,
                            &Va::At {
                                res: *args,
                                offset: *at,
                            },
                            u64::from(*most) * u64::from(sig.stride),
                        ) {
                            out.issue(list_id, op, error);
                        }
                        if *count != NONE {
                            if !count_at.is_multiple_of(4) {
                                out.issue(list_id, op, "indirect count offset is unaligned");
                            } else if let Err(error) = check_view(
                                &resources,
                                &Va::At {
                                    res: *count,
                                    offset: *count_at,
                                },
                                4,
                            ) {
                                out.issue(list_id, op, error);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(out)
}

pub(super) fn report(frame: &Frame) -> Result<String> {
    Ok(audit(frame)?.report())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay::wire::{Blob, Desc, List, Place, Resource, Signature, Submit, Wire};

    #[test]
    fn auditable_frame_covers_draws_mesh_dispatches_and_indirect_ranges() {
        let draw = Cmd::DrawIndexed {
            first: 24,
            indices: 3,
            instances: 1,
            base: -4,
            first_instance: 0,
        };
        let mut commands = Vec::new();
        for command in [
            Cmd::VertexBuffers {
                start: 0,
                count: 1,
                views: Some(vec![(
                    Va::At {
                        res: 1,
                        offset: 128,
                    },
                    64,
                    16,
                )]),
            },
            Cmd::IndexBuffer {
                view: Some((Va::At { res: 1, offset: 0 }, 128, 57)),
            },
            draw.clone(),
            Cmd::DrawIndexed {
                first: 63,
                indices: 3,
                instances: 1,
                base: 0,
                first_instance: 0,
            },
            Cmd::DispatchMesh { groups: [2, 1, 1] },
            Cmd::Indirect {
                signature: 12,
                most: 4,
                args: 1,
                at: 248,
                count: 1,
                count_at: 253,
            },
            draw,
        ] {
            command.put(&mut commands);
        }
        let frame = Frame {
            adapter: "simulated".into(),
            vendor: 0,
            device: 0,
            notes: vec![],
            heaps: vec![],
            resources: vec![Resource {
                id: 1,
                place: Place::Placed { heap: 2, offset: 0 },
                desc: Desc {
                    dimension: 1,
                    alignment: 0,
                    width: 256,
                    height: 1,
                    depth: 1,
                    mips: 1,
                    format: 0,
                    samples: [1, 0],
                    layout: 1,
                    flags: 0,
                },
                made_in: 0,
                clear: None,
                state: vec![0],
                idle: false,
                late: false,
                name: String::new(),
            }],
            roots: vec![],
            codes: vec![],
            pipelines: vec![],
            signatures: vec![Signature {
                id: 12,
                stride: 28,
                args: vec![[4, 0, 0, 0], [10, 0, 0, 0]],
                root: 0,
            }],
            descriptor_heaps: vec![],
            query_heaps: vec![],
            lists: vec![List {
                kind: 0,
                commands: Blob(commands),
            }],
            submits: vec![Submit {
                frame: 1,
                lists: vec![0, MISSING],
                deltas: vec![],
                views: vec![],
            }],
            contents: vec![],
            presents: vec![],
        };

        let folder = tempfile::tempdir().unwrap();
        frame.write(&folder.path().join("frame.bin")).unwrap();
        let report = super::super::geometry_summary(folder.path()).unwrap();
        assert!(report.contains("Direct indexed: 3, direct non-indexed: 0, mesh dispatches: 1, indirect calls: 1 (mesh: 1)"));
        assert!(report.contains("Checked direct indexed ranges: 1; binding and range issues: 4; missing list references: 1"));
        assert!(report.contains("128 bytes for whole views, 6 bytes for draw ranges"));
        assert!(report.contains("indexed draw has no index view"));
    }
}
