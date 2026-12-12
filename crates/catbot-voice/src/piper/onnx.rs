// SPDX-License-Identifier: Apache-2.0
//! Reads what Piper needs out of a voice's `.onnx` file (voice stage R3a): its weights, each
//! conv's settings, and its metadata. Not an ONNX runner: the model itself is written in Rust in
//! `vits.rs`, and this only finds the numbers it uses.
//!
//! An `.onnx` file is a protobuf message (ModelProto). Only a few of its fields matter here, so
//! they're read by hand from the wire format rather than with a protobuf library:
//!
//! - ModelProto: 7 graph, 14 metadata_props (1 key, 2 value).
//! - GraphProto: 1 node, 5 initializer.
//! - NodeProto: 1 input, 2 output, 3 name, 4 op_type, 5 attribute.
//! - AttributeProto: 1 name, 3 i, 8 ints.
//! - TensorProto: 1 dims, 2 data_type (1 is float), 4 float_data, 8 name, 9 raw_data.
//!
//! Exporting to ONNX folds some weights into new, unnamed ones ("onnx::Conv_8168"). Each is
//! given back the name of the layer it belongs to, from the name of the node that uses it
//! ("/flow/flows.6/enc/in_layers.0/Conv" is "flow.flows.6.enc.in_layers.0.weight").

use std::collections::HashMap;

/// A conv's settings, from its node.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConvSpec {
    pub dilation: usize,
    pub padding: usize,
    pub stride: usize,
    pub groups: usize,
}

/// A float weight: its shape and numbers.
#[derive(Clone, Debug)]
pub struct Weight {
    pub dims: Vec<usize>,
    pub data: Vec<f32>,
}

/// What's read out of the file.
#[derive(Debug, Default)]
pub struct Voice {
    /// Float weights by layer name.
    pub weights: HashMap<String, Weight>,
    /// Each conv's settings, by its weight's layer name.
    pub convs: HashMap<String, ConvSpec>,
    pub metadata: HashMap<String, String>,
}

type R<T> = Result<T, String>;

/// One field of a protobuf message.
enum Field<'a> {
    Int(u64),
    Bytes(&'a [u8]),
    Fixed,
}

fn varint(b: &[u8], i: &mut usize) -> R<u64> {
    let mut out = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(*i).ok_or("the voice file ends early")?;
        *i += 1;
        out |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Ok(out);
        }
    }
    Err("the voice file has a number too long".into())
}

/// Every field of a message, in order: (field number, value).
fn fields(b: &[u8]) -> R<Vec<(u32, Field<'_>)>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let key = varint(b, &mut i)?;
        let number = (key >> 3) as u32;
        let field = match key & 7 {
            0 => Field::Int(varint(b, &mut i)?),
            1 => {
                i += 8;
                Field::Fixed
            }
            5 => {
                i += 4;
                Field::Fixed
            }
            2 => {
                let len = varint(b, &mut i)? as usize;
                let end = i.checked_add(len).filter(|e| *e <= b.len()).ok_or("the voice file ends early")?;
                let bytes = &b[i..end];
                i = end;
                Field::Bytes(bytes)
            }
            other => return Err(format!("the voice file has a field of kind {other}, which ONNX doesn't use")),
        };
        out.push((number, field));
    }
    if i > b.len() {
        return Err("the voice file ends early".into());
    }
    Ok(out)
}

/// Repeated whole numbers, packed or one by one.
fn ints(field: &Field<'_>, into: &mut Vec<u64>) -> R<()> {
    match field {
        Field::Int(v) => into.push(*v),
        Field::Bytes(b) => {
            let mut i = 0;
            while i < b.len() {
                into.push(varint(b, &mut i)?);
            }
        }
        Field::Fixed => {}
    }
    Ok(())
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

struct Node {
    op: String,
    name: String,
    inputs: Vec<String>,
    attrs: HashMap<String, Vec<u64>>,
}

fn node(b: &[u8]) -> R<Node> {
    let mut n = Node { op: String::new(), name: String::new(), inputs: Vec::new(), attrs: HashMap::new() };
    for (number, field) in fields(b)? {
        match (number, field) {
            (1, Field::Bytes(v)) => n.inputs.push(text(v)),
            (3, Field::Bytes(v)) => n.name = text(v),
            (4, Field::Bytes(v)) => n.op = text(v),
            (5, Field::Bytes(v)) => {
                let (mut name, mut values) = (String::new(), Vec::new());
                for (number, field) in fields(v)? {
                    match number {
                        1 => {
                            if let Field::Bytes(v) = field {
                                name = text(v);
                            }
                        }
                        3 | 8 => ints(&field, &mut values)?,
                        _ => {}
                    }
                }
                n.attrs.insert(name, values);
            }
            _ => {}
        }
    }
    Ok(n)
}

/// A float initializer, or None for any other kind (the graph's own whole-number constants).
fn tensor(b: &[u8]) -> R<Option<(String, Weight)>> {
    let (mut name, mut dims, mut kind, mut raw, mut floats) = (String::new(), Vec::new(), 0u64, None, Vec::new());
    for (number, field) in fields(b)? {
        match (number, &field) {
            (1, _) => ints(&field, &mut dims)?,
            (2, Field::Int(v)) => kind = *v,
            (8, Field::Bytes(v)) => name = text(v),
            (9, Field::Bytes(v)) => raw = Some(*v),
            (4, Field::Bytes(v)) => floats.extend(v.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))),
            _ => {}
        }
    }
    if kind != 1 {
        return Ok(None);
    }
    let data = match raw {
        Some(raw) => raw.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
        None => floats,
    };
    let dims: Vec<usize> = dims.into_iter().map(|d| d as usize).collect();
    if dims.iter().product::<usize>() != data.len() {
        return Err(format!("the weight {name} isn't the size its shape says"));
    }
    Ok(Some((name, Weight { dims, data })))
}

/// The layer a node belongs to: "/flow/flows.6/enc/in_layers.0/Conv" is "flow.flows.6.enc.in_layers.0".
fn layer_of(node_name: &str) -> Option<String> {
    let path = node_name.trim_start_matches('/');
    let (layer, _op) = path.rsplit_once('/')?;
    Some(layer.replace('/', "."))
}

/// Reads a voice file's weights, conv settings and metadata.
pub fn read(bytes: &[u8]) -> R<Voice> {
    let mut voice = Voice::default();
    let mut graph = None;
    for (number, field) in fields(bytes)? {
        match (number, field) {
            (7, Field::Bytes(g)) => graph = Some(g),
            (14, Field::Bytes(kv)) => {
                let (mut key, mut value) = (String::new(), String::new());
                for (number, field) in fields(kv)? {
                    if let Field::Bytes(v) = field {
                        match number {
                            1 => key = text(v),
                            2 => value = text(v),
                            _ => {}
                        }
                    }
                }
                voice.metadata.insert(key, value);
            }
            _ => {}
        }
    }
    let graph = graph.ok_or("the voice file has no model in it")?;
    let mut found = HashMap::new();
    let mut nodes = Vec::new();
    for (number, field) in fields(graph)? {
        match (number, field) {
            (1, Field::Bytes(b)) => nodes.push(node(b)?),
            (5, Field::Bytes(b)) => {
                if let Some((name, weight)) = tensor(b)? {
                    found.insert(name, weight);
                }
            }
            _ => {}
        }
    }
    // Weights keep their names where the export kept them; the rest get the name of their layer.
    let mut renamed: HashMap<String, String> = HashMap::new();
    for n in &nodes {
        let Some(layer) = layer_of(&n.name) else { continue };
        let weight_input = match n.op.as_str() {
            "Conv" | "ConvTranspose" => n.inputs.get(1),
            // The phoneme table, looked up by Gather (exported under the name "sid").
            "Gather" if layer.ends_with(".emb") => n.inputs.first(),
            _ => None,
        };
        let Some(input) = weight_input.filter(|i| found.contains_key(*i)) else { continue };
        let name = format!("{layer}.weight");
        if matches!(n.op.as_str(), "Conv" | "ConvTranspose") {
            let one = |key: &str, default: u64| n.attrs.get(key).and_then(|v| v.first().copied()).unwrap_or(default) as usize;
            let pads = n.attrs.get("pads").cloned().unwrap_or_default();
            if pads.len() == 2 && pads[0] != pads[1] {
                return Err(format!("{layer} pads its two sides differently, which isn't read yet"));
            }
            voice.convs.insert(name.clone(), ConvSpec { dilation: one("dilations", 1), padding: pads.first().copied().unwrap_or(0) as usize, stride: one("strides", 1), groups: one("group", 1) });
        }
        if *input != name {
            renamed.insert(input.clone(), name);
        }
    }
    for (name, weight) in found {
        let name = renamed.get(&name).cloned().unwrap_or(name);
        voice.weights.insert(name, weight);
    }
    Ok(voice)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A protobuf field: (number, kind) key then the value.
    fn key(number: u32, kind: u8, out: &mut Vec<u8>) {
        varint_into(u64::from(number) << 3 | u64::from(kind), out);
    }
    fn varint_into(mut v: u64, out: &mut Vec<u8>) {
        while v >= 0x80 {
            out.push((v as u8) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }
    fn bytes(number: u32, b: &[u8], out: &mut Vec<u8>) {
        key(number, 2, out);
        varint_into(b.len() as u64, out);
        out.extend_from_slice(b);
    }
    fn int(number: u32, v: u64, out: &mut Vec<u8>) {
        key(number, 0, out);
        varint_into(v, out);
    }

    #[test]
    fn weights_are_read_and_folded_ones_get_their_layers_name() {
        let mut weight = Vec::new();
        int(1, 2, &mut weight);
        int(1, 1, &mut weight);
        int(2, 1, &mut weight);
        bytes(8, b"onnx::Conv_7", &mut weight);
        bytes(9, &[1.5f32.to_le_bytes(), (-2.0f32).to_le_bytes()].concat(), &mut weight);
        let mut ints64 = Vec::new();
        int(1, 1, &mut ints64);
        int(2, 7, &mut ints64);
        bytes(8, b"/Constant_output_0", &mut ints64);
        let mut node_b = Vec::new();
        bytes(1, b"x", &mut node_b);
        bytes(1, b"onnx::Conv_7", &mut node_b);
        bytes(3, b"/flow/flows.6/enc/in_layers.0/Conv", &mut node_b);
        bytes(4, b"Conv", &mut node_b);
        let mut attr = Vec::new();
        bytes(1, b"dilations", &mut attr);
        int(8, 3, &mut attr);
        bytes(5, &attr, &mut node_b);
        let mut attr = Vec::new();
        bytes(1, b"pads", &mut attr);
        bytes(8, &[3, 3], &mut attr);
        bytes(5, &attr, &mut node_b);
        let mut graph = Vec::new();
        bytes(1, &node_b, &mut graph);
        bytes(5, &weight, &mut graph);
        bytes(5, &ints64, &mut graph);
        let mut meta = Vec::new();
        bytes(1, b"sample_rate", &mut meta);
        bytes(2, b"16000", &mut meta);
        let mut model = Vec::new();
        int(1, 8, &mut model);
        bytes(7, &graph, &mut model);
        bytes(14, &meta, &mut model);

        let voice = read(&model).unwrap();
        let w = &voice.weights["flow.flows.6.enc.in_layers.0.weight"];
        assert_eq!((w.dims.clone(), w.data.clone()), (vec![2, 1], vec![1.5, -2.0]));
        assert_eq!(voice.weights.len(), 1, "whole-number constants are left out");
        assert_eq!(voice.convs["flow.flows.6.enc.in_layers.0.weight"], ConvSpec { dilation: 3, padding: 3, stride: 1, groups: 1 });
        assert_eq!(voice.metadata["sample_rate"], "16000");
        assert!(read(&model[..model.len() - 3]).is_err(), "a cut-off file is refused");
    }
}
