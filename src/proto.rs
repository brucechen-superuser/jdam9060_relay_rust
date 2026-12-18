use crate::types::RelayError;

/// 將位元組切片格式化為空白分隔的大寫十六進位字串（例如 `"01 46 20 00"`）。
pub fn format_hex(data: &[u8]) -> String {
    data.iter()
        .map(|b| format!("{:02X}", b))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 計算 Modbus RTU 標準 CRC16（初始值 `0xFFFF`，反射多項式 `0xA001`）。
pub fn calc_crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= byte as u16;
        for _ in 0..8 {
            if (crc & 0x0001) != 0 {
                crc = (crc >> 1) ^ 0xA001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

/// 組裝完整 Modbus RTU 訊框：在 `payload` 後方附加 2 bytes Little-Endian CRC16。
pub fn build_rtu_frame(payload: &[u8]) -> Vec<u8> {
    let crc = calc_crc16(payload);
    let mut frame = Vec::with_capacity(payload.len() + 2);
    frame.extend_from_slice(payload);
    frame.extend_from_slice(&crc.to_le_bytes());
    frame
}

/// 組裝 Modbus TCP MBAP 訊框：在 `payload`（通常為 Unit ID + PDU）前方加上 6 bytes MBAP 標頭。
#[allow(dead_code)]
pub fn build_mbap_frame(tx_id: u16, payload: &[u8]) -> Vec<u8> {
    let len = payload.len() as u16;
    let mut frame = Vec::with_capacity(payload.len() + 6);
    frame.extend_from_slice(&tx_id.to_be_bytes()); // Transaction ID
    frame.extend_from_slice(&0u16.to_be_bytes()); // Protocol ID = 0x0000
    frame.extend_from_slice(&len.to_be_bytes()); // Length = 後續位元組數
    frame.extend_from_slice(payload);
    frame
}

/// 檢查原始回應是否為 Modbus 例外回應（功能碼最高位元 `0x80`）。
/// 閘道器模式下例外碼 `0x0A` / `0x0B` 映射為 `RelayError::Timeout`，其餘映射為 `RelayError::Comm`。
pub fn check_exception_response(resp: &[u8], is_gateway: bool) -> Result<(), RelayError> {
    if resp.len() < 2 {
        return Ok(());
    }

    let func = resp[1];
    if (func & 0x80) == 0 {
        return Ok(());
    }

    let exc_code = if resp.len() >= 3 { resp[2] } else { 0 };
    let hex_log = format_hex(resp);

    if is_gateway && (exc_code == 0x0A || exc_code == 0x0B) {
        return Err(RelayError::Timeout(format!(
            "WAR0070 閘道器回報後端 JDAM-9060 無回應（異常碼 0x{:02X}）：{}",
            exc_code, hex_log
        )));
    }

    Err(RelayError::Comm(format!(
        "裝置或閘道回傳異常碼 0x{:02X}（{}）",
        exc_code, hex_log
    )))
}

/// 驗證回應封包（例外碼、最小長度與可選尾端 2 bytes Little-Endian CRC16），並擷取前 `expected_pdu_len` bytes。
pub fn validate_response(
    resp: &[u8],
    expected_pdu_len: usize,
    has_trailing_crc: bool,
    is_gateway: bool,
) -> Result<Vec<u8>, RelayError> {
    check_exception_response(resp, is_gateway)?;

    let hex_log = format_hex(resp);
    if resp.len() < expected_pdu_len {
        return Err(RelayError::Comm(format!(
            "回應長度不足（預期 {} bytes，實際 {} bytes）：{}",
            expected_pdu_len,
            resp.len(),
            hex_log
        )));
    }

    if has_trailing_crc && resp.len() >= expected_pdu_len + 2 {
        let rx_crc = u16::from_le_bytes([
            resp[expected_pdu_len],
            resp[expected_pdu_len + 1],
        ]);
        let calc_crc = calc_crc16(&resp[..expected_pdu_len]);
        if rx_crc != calc_crc {
            return Err(RelayError::Comm(format!(
                "CRC 校驗失敗：收到 {:04X}，預期 {:04X}（{}）",
                rx_crc, calc_crc, hex_log
            )));
        }
    }

    Ok(resp[..expected_pdu_len].to_vec())
}

/// 組裝 JDAM 自訂指令 `0x46` 子功能碼 `0x20`（讀取韌體版本）的完整 RTU 請求訊框（共 6 bytes）。
pub fn build_firmware_rtu_request(slave_id: u8) -> Vec<u8> {
    let payload = [slave_id, 0x46, 0x20, 0x00];
    build_rtu_frame(&payload)
}

/// 解析 JDAM `0x46:0x20` 韌體版本 RTU 回應（6 bytes PDU + 2 bytes CRC = 8 bytes）。
pub fn parse_fw_version_rtu_response(
    resp: &[u8],
    is_gateway: bool,
) -> Result<String, RelayError> {
    let pdu = validate_response(resp, 6, true, is_gateway)?;
    let raw_hex = format_hex(&pdu[3..6]);
    Ok(format!(
        "{:X}{:02X}.{:02X} (RAW: {})",
        pdu[3], pdu[4], pdu[5], raw_hex
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_hex() {
        assert_eq!(format_hex(&[]), "");
        assert_eq!(format_hex(&[0x01, 0x46, 0x20, 0x00]), "01 46 20 00");
    }

    #[test]
    fn test_calc_crc16_and_build_rtu_frame() {
        // 01 01 01 00 00 01 -> CRC16 LE 為 FC 36
        let req = [0x01, 0x01, 0x01, 0x00, 0x00, 0x01];
        assert_eq!(calc_crc16(&req), 0x36FC);
        assert_eq!(
            build_rtu_frame(&req),
            vec![0x01, 0x01, 0x01, 0x00, 0x00, 0x01, 0xFC, 0x36]
        );
    }

    #[test]
    fn test_build_mbap_frame() {
        let pdu = [0x01, 0x01, 0x01, 0x01];
        let mbap = build_mbap_frame(0x0001, &pdu);
        assert_eq!(mbap, vec![0x00, 0x01, 0x00, 0x00, 0x00, 0x04, 0x01, 0x01, 0x01, 0x01]);
    }

    #[test]
    fn test_check_exception_response_gateway_timeout() {
        let resp = [0x01, 0x81, 0x0B];
        let err = check_exception_response(&resp, true).unwrap_err();
        assert!(matches!(err, RelayError::Timeout(_)));
    }

    #[test]
    fn test_check_exception_response_normal_comm_error() {
        let resp = [0x01, 0xC6, 0x02];
        let err = check_exception_response(&resp, false).unwrap_err();
        assert!(matches!(err, RelayError::Comm(_)));
    }

    #[test]
    fn test_validate_response_crc_mismatch() {
        // 合法回應 01 46 20 0D 02 01 的 CRC LE 為 D2 A6，刻意改壞最後一位元組
        let bad_resp = [0x01, 0x46, 0x20, 0x0D, 0x02, 0x01, 0xD2, 0x00];
        let err = validate_response(&bad_resp, 6, true, false).unwrap_err();
        assert!(matches!(err, RelayError::Comm(_)));
        assert!(err.to_string().contains("CRC"));
    }

    #[test]
    fn test_fw_version_request_and_response() {
        // 01 46 20 00 -> CRC LE 為 F9 CD
        assert_eq!(
            build_firmware_rtu_request(0x01),
            vec![0x01, 0x46, 0x20, 0x00, 0xF9, 0xCD]
        );

        // 回應 01 46 20 0D 02 01 + CRC D2 A6
        let resp = [0x01, 0x46, 0x20, 0x0D, 0x02, 0x01, 0xD2, 0xA6];
        let ver = parse_fw_version_rtu_response(&resp, false).unwrap();
        assert_eq!(ver, "D02.01 (RAW: 0D 02 01)");
    }
}