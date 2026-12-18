use jdam9060_relay::conn::{ConnConfig, RelayConn};
use jdam9060_relay::logic::{unpack_bits_array, verify_single_channel_state};
use jdam9060_relay::types::{ConnMode, DEFAULT_BAUDRATE, DEFAULT_SLAVE_ID};

use crate::pressure_proto::{p_proto_build_mbap_frame, p_proto_build_rtu_frame};
use crate::pressure_types::{PressureStatus, PRESSURE_RELAY_COUNT};

pub struct PressureConnHandle {
    pub conn: RelayConn,
    pub last_error: String,
    pub tx_id: u16,
}

pub fn p_conn_create(
    mode: ConnMode,
    addr: &str,
    port: u16,
    baudrate: u32,
    slave_id: u8,
) -> PressureConnHandle {
    let mut cfg = ConnConfig::new(mode, addr, port);
    cfg.baudrate = if baudrate > 0 { baudrate } else { DEFAULT_BAUDRATE };
    cfg.slave_id = if slave_id > 0 { slave_id } else { DEFAULT_SLAVE_ID };
    PressureConnHandle {
        conn: RelayConn::new(cfg),
        last_error: String::new(),
        tx_id: 0,
    }
}

pub async fn p_conn_destroy(mut handle: PressureConnHandle) {
    p_conn_close(&mut handle).await;
}

pub fn p_conn_set_error(handle: &mut PressureConnHandle, msg: &str) {
    handle.last_error = msg.to_string();
}

pub fn p_conn_next_tx_id(handle: &mut PressureConnHandle) -> u16 {
    handle.tx_id = handle.tx_id.wrapping_add(1);
    if handle.tx_id == 0 {
        handle.tx_id = 1;
    }
    handle.tx_id
}

pub async fn p_conn_open(handle: & mut PressureConnHandle) -> PressureStatus {
    match handle.conn.open().await {
        Ok(()) => {
            p_conn_set_error(handle, "");
            PressureStatus::Ok
        }
        Err(err) => {
            p_conn_set_error(handle, &err.to_string());
            PressureStatus::from(&err)
        }
    }
}

pub async fn p_conn_close(handle: &mut PressureConnHandle) {
    let _ = handle.conn.close().await;
    println!("[系統] 連線已關閉。");
}

pub async fn p_conn_read_coils(
    handle: & mut PressureConnHandle,
    addr: u16,
    nb: u16,
    dest: &mut [u8],
) -> PressureStatus {
    if nb == 0 || dest.len() < (nb as usize) {
        return PressureStatus::ErrParam;
    }
    match handle.conn.read_coils(addr, nb).await {
        Ok(bits) => {
            for (i, &b) in bits.iter().take(nb as usize).enumerate() {
                dest[i] = if b { 1 } else { 0 };
            }
            PressureStatus::Ok
        }
        Err(err) => {
            p_conn_set_error(handle, &err.to_string());
            PressureStatus::from(&err)
        }
    }
}

pub async fn p_conn_write_single_coil(
    handle: & mut PressureConnHandle,
    addr: u16,
    turn_on: bool,
) -> PressureStatus {
    match handle.conn.write_single_coil(addr, turn_on).await {
        Ok(()) => PressureStatus::Ok,
        Err(err) => {
            p_conn_set_error(handle, &err.to_string());
            PressureStatus::from(&err)
        }
    }
}

pub async fn p_conn_read_protocol_mode(
    handle: & mut PressureConnHandle,
    is_rtu: &mut i32,
) -> PressureStatus {
    match handle.conn.read_protocol_mode().await {
        Ok(val) => {
            *is_rtu = if val { 1 } else { 0 };
            PressureStatus::Ok
        }
        Err(err) => {
            p_conn_set_error(handle, &err.to_string());
            PressureStatus::from(&err)
        }
    }
}

pub async fn p_conn_set_modbus_rtu_mode(
    handle: & mut PressureConnHandle,
    is_rtu: &mut i32,
) -> PressureStatus {
    match handle.conn.set_modbus_rtu_mode().await {
        Ok(val) => {
            *is_rtu = if val { 1 } else { 0 };
            PressureStatus::Ok
        }
        Err(err) => {
            p_conn_set_error(handle, &err.to_string());
            PressureStatus::from(&err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn p_conn_control_and_verify_single(
    handle: &mut PressureConnHandle,
    channel: usize,
    turn_on: bool,
    out_states: Option<&mut [i32; PRESSURE_RELAY_COUNT]>,
    mut tx_out: Option<&mut [u8]>,
    tx_len_out: Option<&mut usize>,
    rx_out: Option<&mut [u8]>,
    mut rx_len_out: Option<&mut usize>,
) -> PressureStatus {
    if channel >= PRESSURE_RELAY_COUNT {
        return PressureStatus::ErrParam;
    }

    let coil_val: u16 = if turn_on { 0xFF00 } else { 0x0000 };
    let slave_id = handle.conn.config.slave_id;
    let mode = handle.conn.config.mode;
    let fc05_pdu: [u8; 6] = [
        slave_id,
        0x05,
        ((channel >> 8) & 0x00FF) as u8,
        (channel & 0x00FF) as u8,
        ((coil_val >> 8) & 0x00FF) as u8,
        (coil_val & 0x00FF) as u8,
    ];

    let mut tx_len: usize = 0;
    let mut tx_id: u16 = 0;

    if mode == ConnMode::ModbusTcp {
        tx_id = p_conn_next_tx_id(handle);
        if let Some(buf) = tx_out.as_deref_mut() {
            if buf.len() >= fc05_pdu.len() + 6 {
                tx_len = p_proto_build_mbap_frame(tx_id, &fc05_pdu, buf);
            }
        }
    } else if let Some(buf) = tx_out.as_deref_mut() {
        if buf.len() >= fc05_pdu.len() + 2 {
            tx_len = p_proto_build_rtu_frame(&fc05_pdu, buf);
        }
    }

    if let Some(t_len) = tx_len_out {
        *t_len = tx_len;
    }
    if let Some(r_len) = rx_len_out.as_deref_mut() {
        *r_len = 0;
    }

    let st = p_conn_write_single_coil(handle, channel as u16, turn_on).await;
    if st != PressureStatus::Ok {
        return st;
    }

    let mut coil_bits = [0u8; PRESSURE_RELAY_COUNT];
    let st = p_conn_read_coils(handle, 0, PRESSURE_RELAY_COUNT as u16, &mut coil_bits).await;
    if st != PressureStatus::Ok {
        return st;
    }

    let bool_bits: [bool; PRESSURE_RELAY_COUNT] = [
        coil_bits[0] != 0,
        coil_bits[1] != 0,
        coil_bits[2] != 0,
        coil_bits[3] != 0,
    ];
    let unpacked: [bool; PRESSURE_RELAY_COUNT] = unpack_bits_array(&bool_bits);

    if let Some(states) = out_states {
        for i in 0..PRESSURE_RELAY_COUNT {
            states[i] = if unpacked[i] { 1 } else { 0 };
        }
    }

    if let Some(r_buf) = rx_out {
        if !r_buf.is_empty() {
            if mode == ConnMode::ModbusTcp && tx_len >= 9 {
                let mut mask: u8 = 0;
                for (i, &on) in unpacked.iter().enumerate() {
                    if on {
                        mask |= 1u8 << i;
                    }
                }
                let resp_pdu: [u8; 4] = [slave_id, 0x01, 0x01, mask];
                let rlen = p_proto_build_mbap_frame(tx_id, &resp_pdu, r_buf);
                if let Some(r_len) = rx_len_out.as_deref_mut() {
                    *r_len = rlen;
                }
            } else if tx_len > 0 && r_buf.len() >= tx_len {
                if let Some(t_buf) = tx_out.as_deref() {
                    r_buf[..tx_len].copy_from_slice(&t_buf[..tx_len]);
                    if let Some(r_len) = rx_len_out {
                        *r_len = tx_len;
                    }
                }
            }
        }
    }

    if let Err(verify_err) = verify_single_channel_state(channel, turn_on, &unpacked) {
        p_conn_set_error(handle, &verify_err.to_string());
        return PressureStatus::ErrVerify;
    }

    PressureStatus::Ok
}
