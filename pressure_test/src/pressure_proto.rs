use jdam9060_relay::proto::{build_mbap_frame, build_rtu_frame, calc_crc16, format_hex};

#[allow(dead_code)]
pub fn p_proto_calc_crc16(data: &[u8]) -> u16 {
    calc_crc16(data)
}

pub fn p_proto_build_rtu_frame(payload: &[u8], out_frame: &mut [u8]) -> usize {
    let built = build_rtu_frame(payload);
    if out_frame.len() < built.len() {
        return 0;
    }
    out_frame[..built.len()].copy_from_slice(&built);
    built.len()
}

pub fn p_proto_build_mbap_frame(tx_id: u16, payload: &[u8], out_frame: &mut [u8]) -> usize {
    let built = build_mbap_frame(tx_id, payload);
    if out_frame.len() < built.len() {
        return 0;
    }
    out_frame[..built.len()].copy_from_slice(&built);
    built.len()
}

pub fn p_proto_format_hex(data: &[u8], out_str: &mut String) -> usize {
    out_str.clear();
    if data.is_empty() {
        out_str.push_str("(none)");
    } else {
        out_str.push_str(&format_hex(data));
    }
    out_str.len()
}