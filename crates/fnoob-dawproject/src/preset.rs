use fnoob_core::model::CLAP_CLASS_PREFIX;

const HEADER: usize = 48;

pub fn swap_guid(hex: &str) -> Option<String> {
    if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    const ORDER: [usize; 16] = [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15];
    Some(
        ORDER
            .iter()
            .map(|i| hex[i * 2..i * 2 + 2].to_ascii_uppercase())
            .collect(),
    )
}

pub fn uuid(hex: &str) -> String {
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

pub fn device_id(class_id: &str) -> String {
    match class_id.strip_prefix(CLAP_CLASS_PREFIX) {
        Some(id) => id.to_owned(),
        None => swap_guid(class_id).map_or_else(|| class_id.to_owned(), |hex| uuid(&hex)),
    }
}

pub fn write_vst3(class_id: &str, component: &[u8], controller: Option<&[u8]>) -> Vec<u8> {
    let mut chunks = vec![(*b"Comp", component)];
    if let Some(controller) = controller {
        chunks.push((*b"Cont", controller));
    }
    let size: usize = chunks.iter().map(|(_, data)| data.len()).sum();
    let mut out = Vec::with_capacity(HEADER + size + 64);
    out.extend(b"VST3");
    out.extend(1i32.to_le_bytes());
    let id = swap_guid(class_id).unwrap_or_else(|| "0".repeat(32));
    out.extend(id.as_bytes());
    out.extend(((HEADER + size) as i64).to_le_bytes());
    for (_, data) in &chunks {
        out.extend(*data);
    }
    out.extend(b"List");
    out.extend((chunks.len() as i32).to_le_bytes());
    let mut at = HEADER;
    for (name, data) in chunks {
        out.extend(name);
        out.extend((at as i64).to_le_bytes());
        out.extend((data.len() as i64).to_le_bytes());
        at += data.len();
    }
    out
}

pub struct Vst3Preset {
    pub class_id: String,
    pub component: Vec<u8>,
    pub controller: Option<Vec<u8>>,
}

fn number(data: &[u8], at: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(8)?)?;
    usize::try_from(i64::from_le_bytes(bytes.try_into().ok()?)).ok()
}

pub fn read_vst3(data: &[u8]) -> Option<Vst3Preset> {
    if data.get(..4)? != b"VST3" {
        return None;
    }
    let class_id = std::str::from_utf8(data.get(8..40)?).ok()?.to_owned();
    let list = number(data, 40)?;
    if data.get(list..list.checked_add(4)?)? != b"List" {
        return None;
    }
    let count = data.get(list + 4..list + 8)?;
    let count = i32::from_le_bytes(count.try_into().ok()?).clamp(0, 128) as usize;
    let mut component = None;
    let mut controller = None;
    for entry in 0..count {
        let at = list + 8 + entry * 20;
        let name = data.get(at..at + 4)?;
        let start = number(data, at + 4)?;
        let size = number(data, at + 12)?;
        let chunk = data.get(start..start.checked_add(size)?)?;
        match name {
            b"Comp" => component = Some(chunk.to_vec()),
            b"Cont" => controller = Some(chunk.to_vec()),
            _ => {}
        }
    }
    Some(Vst3Preset {
        class_id,
        component: component?,
        controller,
    })
}

pub fn read_clap<'a>(data: &'a [u8], id: &str) -> &'a [u8] {
    let rest = match data.strip_prefix(b"clap") {
        Some(rest) if !id.is_empty() => rest,
        _ => return data,
    };
    (0..=8)
        .find_map(|skip| rest.get(skip..)?.strip_prefix(id.as_bytes()))
        .unwrap_or(data)
}
