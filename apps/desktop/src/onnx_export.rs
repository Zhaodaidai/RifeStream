//! DistilDRBA v2_lite exporter. Reads named F32 safetensors weights and writes
//! an ONNX protobuf with regenerated spatial grids, shapes and normalizers.
//! The architecture is shipped separately from weights and from disposable caches.
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone)]
struct Field {
    number: u32,
    wire: u8,
    data: Vec<u8>,
}
fn varint(data: &[u8], at: &mut usize) -> Result<u64> {
    let mut value = 0u64;
    for shift in (0..70).step_by(7) {
        let byte = *data.get(*at).context("Truncated protobuf varint")?;
        *at += 1;
        ensure!(shift < 63 || byte <= 1, "Protobuf varint overflow");
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(value);
        }
    }
    bail!("Invalid protobuf varint")
}
fn put_varint(mut value: u64, out: &mut Vec<u8>) {
    while value > 127 {
        out.push((value as u8 & 127) | 128);
        value >>= 7;
    }
    out.push(value as u8);
}
fn message(data: &[u8]) -> Result<Vec<Field>> {
    let mut at = 0;
    let mut fields = Vec::new();
    while at < data.len() {
        let tag = varint(data, &mut at)?;
        let wire = (tag & 7) as u8;
        ensure!(tag >> 3 > 0, "Invalid protobuf field");
        let start = at;
        let (begin, end) = match wire {
            0 => {
                varint(data, &mut at)?;
                (start, at)
            }
            1 => (at, at.checked_add(8).context("Field overflow")?),
            5 => (at, at.checked_add(4).context("Field overflow")?),
            2 => {
                let size = usize::try_from(varint(data, &mut at)?)?;
                (at, at.checked_add(size).context("Field overflow")?)
            }
            _ => bail!("Unsupported protobuf wire type {wire}"),
        };
        let value = data.get(begin..end).context("Truncated protobuf field")?;
        fields.push(Field {
            number: (tag >> 3) as u32,
            wire,
            data: value.to_vec(),
        });
        at = end;
    }
    Ok(fields)
}
fn encode(fields: &[Field]) -> Vec<u8> {
    let mut out = Vec::new();
    for field in fields {
        put_varint(
            u64::from(field.number) * 8 + u64::from(field.wire),
            &mut out,
        );
        if field.wire == 2 {
            put_varint(field.data.len() as u64, &mut out);
        }
        out.extend_from_slice(&field.data);
    }
    out
}
fn get(fields: &[Field], number: u32) -> Result<&[u8]> {
    Ok(&fields
        .iter()
        .find(|f| f.number == number)
        .context("Missing protobuf field")?
        .data)
}
fn integer(data: &[u8]) -> Result<u64> {
    varint(data, &mut 0)
}
fn int_field(number: u32, value: u64) -> Field {
    let mut data = Vec::new();
    put_varint(value, &mut data);
    Field {
        number,
        wire: 0,
        data,
    }
}
fn set(fields: &mut Vec<Field>, number: u32, data: Vec<u8>) {
    if let Some(field) = fields.iter_mut().find(|f| f.number == number) {
        field.data = data;
    } else {
        fields.push(Field {
            number,
            wire: 2,
            data,
        });
    }
}
fn dims(tensor: &[Field]) -> Result<Vec<u64>> {
    tensor
        .iter()
        .filter(|f| f.number == 1)
        .map(|f| {
            ensure!(f.wire == 0, "Unexpected packed tensor dimensions");
            integer(&f.data)
        })
        .collect()
}
#[derive(Deserialize)]
struct Slot {
    node: String,
    axis: String,
    divisor: u32,
    kind: String,
}
#[derive(Deserialize)]
struct Spec {
    model: String,
    version: u32,
    weights_sha256: String,
    graph_sha256: String,
    slots: Vec<Slot>,
}
fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn spatial_tensor(data: &[u8], slot: &Slot, width: u32, height: u32) -> Result<Vec<u8>> {
    let mut tensor = message(data)?;
    ensure!(
        slot.divisor > 0 && matches!(slot.axis.as_str(), "width" | "height"),
        "Invalid spatial spec"
    );
    let size = if slot.axis == "width" { width } else { height } / slot.divisor;
    ensure!(size > 1, "Spatial grid too small");
    let raw = match slot.kind.as_str() {
        "grid" => {
            ensure!(integer(get(&tensor, 2)?)? == 11, "Expected DOUBLE grid");
            let mut shape = dims(&tensor)?;
            ensure!(shape.len() == 4, "Invalid grid shape");
            shape[if slot.axis == "width" { 3 } else { 2 }] = size.into();
            tensor.retain(|f| f.number != 1);
            let mut dimensions: Vec<_> = shape.into_iter().map(|n| int_field(1, n)).collect();
            dimensions.extend(tensor);
            tensor = dimensions;
            let step = 2.0 / f64::from(size - 1);
            (0..size)
                .flat_map(|i| (-1.0 + f64::from(i) * step).to_le_bytes())
                .collect()
        }
        "shape" => {
            ensure!(integer(get(&tensor, 2)?)? == 7, "Expected INT64 shape");
            let mut shape = [-1i64; 4];
            shape[if slot.axis == "width" { 3 } else { 2 }] = size.into();
            shape.into_iter().flat_map(i64::to_le_bytes).collect()
        }
        "divisor" => {
            ensure!(integer(get(&tensor, 2)?)? == 1, "Expected FLOAT normalizer");
            ((size - 1) as f32 / 2.0).to_le_bytes().to_vec()
        }
        _ => bail!("Unknown spatial constant type"),
    };
    set(&mut tensor, 9, raw);
    Ok(encode(&tensor))
}
fn io_shape(data: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let mut value = message(data)?;
    let mut typ = message(get(&value, 2)?)?;
    let mut tensor = message(get(&typ, 1)?)?;
    let mut shape = message(get(&tensor, 2)?)?;
    ensure!(shape.len() == 4, "Expected NCHW input/output");
    for (axis, dimension) in [(2, height), (3, width)] {
        shape[axis].data = encode(&[int_field(1, dimension.into())]);
    }
    set(&mut tensor, 2, encode(&shape));
    set(&mut typ, 1, encode(&tensor));
    set(&mut value, 2, encode(&typ));
    Ok(encode(&value))
}

pub fn export(root: &Path, width: u32, height: u32) -> Result<PathBuf> {
    ensure!(
        (64..=8192).contains(&width)
            && (64..=8192).contains(&height)
            && width.is_multiple_of(64)
            && height.is_multiple_of(64),
        "ONNX dimensions must be 64-aligned, in 64..8192"
    );
    let assets = root.join("resources/models");
    let spec: Spec = serde_json::from_slice(
        &fs::read(assets.join("distildrba-v2-lite.json"))
            .context("Missing bundled DistilDRBA export specification")?,
    )?;
    ensure!(
        spec.model == "distildrba-v2-lite" && spec.version == 1,
        "Unsupported model export specification"
    );
    let weights =
        fs::read(assets.join("distildrba-v2-lite.safetensors")).context("Missing model weights")?;
    let architecture = fs::read(assets.join("distildrba-v2-lite.graph.pb"))
        .context("Missing model architecture")?;
    ensure!(
        digest(&weights) == spec.weights_sha256 && digest(&architecture) == spec.graph_sha256,
        "Model weights/architecture integrity check failed"
    );
    let header_size = usize::try_from(u64::from_le_bytes(
        weights
            .get(..8)
            .context("Truncated safetensors")?
            .try_into()?,
    ))?;
    let start = 8usize
        .checked_add(header_size)
        .context("Safetensors header overflow")?;
    let header: HashMap<String, Value> =
        serde_json::from_slice(weights.get(8..start).context("Truncated weights header")?)?;
    let payload = weights.get(start..).context("Truncated weights")?;
    let mut model = message(&architecture)?;
    let mut graph = message(get(&model, 7)?)?;
    let slots: HashMap<_, _> = spec.slots.iter().map(|s| (s.node.as_str(), s)).collect();
    ensure!(slots.len() == spec.slots.len(), "Duplicate spatial slot");
    let mut patched = 0;
    let mut tensors = 0;
    for field in &mut graph {
        match field.number {
            5 => {
                let mut tensor = message(&field.data)?;
                let name = std::str::from_utf8(get(&tensor, 8)?)?;
                let parameter = header.get(name).context("Weight tensor missing")?;
                ensure!(
                    parameter["dtype"] == "F32" && integer(get(&tensor, 2)?)? == 1,
                    "Weight dtype mismatch"
                );
                let shape: Vec<u64> = serde_json::from_value(parameter["shape"].clone())?;
                ensure!(dims(&tensor)? == shape, "Weight shape mismatch for {name}");
                let offsets: [usize; 2] =
                    serde_json::from_value(parameter["data_offsets"].clone())?;
                let raw = payload
                    .get(offsets[0]..offsets[1])
                    .context("Invalid tensor offsets")?;
                let bytes = shape.iter().try_fold(4u64, |n, d| {
                    n.checked_mul(*d).context("Weight shape overflow")
                })?;
                ensure!(bytes == raw.len() as u64, "Weight byte length mismatch");
                set(&mut tensor, 9, raw.to_vec());
                field.data = encode(&tensor);
                tensors += 1;
            }
            1 => {
                let mut node = message(&field.data)?;
                let name = std::str::from_utf8(get(&node, 3)?)?;
                if let Some(slot) = slots.get(name) {
                    ensure!(
                        get(&node, 4)? == b"Constant",
                        "Spatial slot is not Constant"
                    );
                    let mut attribute = message(get(&node, 5)?)?;
                    let data = spatial_tensor(get(&attribute, 5)?, slot, width, height)?;
                    set(&mut attribute, 5, data);
                    set(&mut node, 5, encode(&attribute));
                    field.data = encode(&node);
                    patched += 1;
                }
            }
            11 | 12 => {
                let name = message(&field.data)?;
                if get(&name, 1)? != b"timestep" {
                    field.data = io_shape(&field.data, width, height)?;
                }
            }
            _ => {}
        }
    }
    ensure!(
        patched == slots.len() && tensors == 98 && tensors == header.len(),
        "Incomplete model export"
    );
    set(&mut model, 7, encode(&graph));
    let bytes = encode(&model);
    let directory = root.join(".engines/native");
    fs::create_dir_all(&directory)?;
    let target = directory.join(format!("distildrba-{width}x{height}.onnx"));
    let temporary = directory.join(format!("export-{}.tmp", uuid::Uuid::new_v4()));
    fs::write(&temporary, &bytes)?;
    if let Err(error) = fs::rename(&temporary, &target) {
        let _ = fs::remove_file(&temporary);
        // A concurrent exporter may have completed the identical artifact.
        ensure!(
            fs::read(&target).ok().is_some_and(|b| b == bytes),
            "Commit ONNX failed: {error}"
        );
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protobuf_rejects_truncation_and_roundtrips() {
        let data = encode(&[
            int_field(1, 8192),
            Field {
                number: 7,
                wire: 2,
                data: vec![0, 1, 2],
            },
        ]);
        assert_eq!(encode(&message(&data).unwrap()), data);
        assert!(message(&[0x0a, 0x7f]).is_err());
        assert!(message(&[0x08, 0xff]).is_err());
    }
    #[test]
    fn exports_from_bundled_weights_without_cached_onnx() {
        let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../native/models");
        let test = std::env::temp_dir().join(format!("rife-export-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(test.join("resources/models")).unwrap();
        for name in [
            "distildrba-v2-lite.json",
            "distildrba-v2-lite.graph.pb",
            "distildrba-v2-lite.safetensors",
        ] {
            fs::copy(assets.join(name), test.join("resources/models").join(name)).unwrap();
        }
        assert!(!test.join(".engines").exists());
        let file = export(&test, 1472, 1088).unwrap();
        let bytes = fs::read(file).unwrap();
        let graph = message(get(&message(&bytes).unwrap(), 7).unwrap()).unwrap();
        assert_eq!(graph.iter().filter(|f| f.number == 5).count(), 98);
        for field in graph.iter().filter(|f| f.number == 11) {
            let value = message(&field.data).unwrap();
            if get(&value, 1).unwrap() == b"timestep" {
                continue;
            }
            let typ = message(get(&value, 2).unwrap()).unwrap();
            let tensor = message(get(&typ, 1).unwrap()).unwrap();
            let shape = message(get(&tensor, 2).unwrap()).unwrap();
            assert_eq!(
                integer(get(&message(&shape[2].data).unwrap(), 1).unwrap()).unwrap(),
                1088
            );
            assert_eq!(
                integer(get(&message(&shape[3].data).unwrap(), 1).unwrap()).unwrap(),
                1472
            );
        }
        assert!(export(&test, 1473, 1088).is_err());
        fs::write(
            test.join("resources/models/distildrba-v2-lite.safetensors"),
            b"corrupt",
        )
        .unwrap();
        assert!(export(&test, 1920, 1088).is_err());
        assert!(
            !test
                .join(".engines/native/distildrba-1920x1088.onnx")
                .exists()
        );
        fs::remove_dir_all(test).unwrap();
        println!(
            "RUST_ONNX_EXPORT_VERIFIED weights=98 empty_cache=true shape=1472x1088 corrupt_weights=rejected no_python=true"
        );
    }
}
