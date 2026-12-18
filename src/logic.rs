use crate::conn::RelayConn;
use crate::types::{IoReport, RelayError, DI_COUNT, RELAY_COUNT};


/// 將狀態切片轉為 8-bit 位元遮罩（Bitmask）。
/// 索引 0 對應 bit 0（`0x01`），最多只取前 8 個元素。
#[allow(dead_code)]
pub fn states_to_bitmask(states: &[bool]) -> u8 {
    let mut mask: u8 = 0;
    for (idx, &is_on) in states.iter().take(8).enumerate() {
        if is_on {
            mask |= 1u8 <<idx;
        }
    }
    mask
}

/// 將位元切片展開為固定長度的 `bool` 陣列（不足補 `false`，超出截斷）。
pub fn unpack_bits_array<const N: usize>(bits: &[bool]) -> [bool; N] {
    let mut out = [false; N];
    for (dst, &src) in out.iter_mut().zip(bits.iter()) {
        *dst = src;
    }
    out
}

/// 驗證單一繼電器通道的回讀狀態是否與期望一致。
pub fn verify_single_channel_state(
    channel: usize,
    expected_on: bool,
    actual_states: &[bool; RELAY_COUNT],
) -> Result<(), RelayError> {
    if channel >= RELAY_COUNT {
        return Err(RelayError::InvalidParam(format!(
            "繼電器通道索引超出範圍：{}（合法範圍 0..{}）",
            channel, RELAY_COUNT
        )));
    }

    let actual_on = actual_states[channel];
    if actual_on != expected_on {
        return Err(RelayError::VerifyFailed(format!(
            "RL{} 狀態驗證失敗：預期為 {}，但回讀結果為 {}",
            channel + 1,
            if expected_on { "ON" } else { "OFF" },
            if actual_on { "ON" } else { "OFF" }
        )));
    }

    Ok(())
}

/// 逐一比對所有繼電器通道的回讀狀態是否與目標陣列一致。
pub fn verify_all_channels_state(
    target_states: &[bool; RELAY_COUNT],
    actual_states: &[bool; RELAY_COUNT],
) -> Result<(), RelayError> {
    let mismatched: Vec<String> = target_states
        .iter()
        .zip(actual_states.iter())
        .enumerate()
        .filter_map(| (idx, (&expected, &actual)) | {
            if expected != actual {
                Some(format!(
                    "RL{}(預期 {}, 實際 {})",
                    idx + 1,
                    if expected { "ON" } else { "OFF" },
                    if actual { "ON" } else { "OFF" }
                ))
            } else {
                None
            }
        })
        .collect();

    if !mismatched.is_empty() {
        return Err(RelayError::VerifyFailed(format!(
            "四路繼電器同步狀態驗證失敗：{}",
            mismatched.join(", ")
        )));
    }

    Ok(())
}

/// 寫入單一繼電器通道（FC05）並回讀全通道狀態驗證。
pub async fn verify_single_relay(
    conn: &mut RelayConn,
    channel: usize,
    expected_on: bool,
) -> Result<[bool; RELAY_COUNT], RelayError> {
    if channel >= RELAY_COUNT {
        return Err(RelayError::InvalidParam(format!(
            "繼電器通道索引超出範圍：{}（合法範圍 0..{}）",
            channel, RELAY_COUNT
        )));
    }

    conn.write_single_coil(channel as u16, expected_on).await?;
    let coils = conn.read_coils(0, RELAY_COUNT as u16).await?;
    let states: [bool; RELAY_COUNT] = unpack_bits_array(&coils);
    verify_single_channel_state(channel, expected_on, &states)?;
    Ok(states)
}

/// 批次設定所有繼電器通道並回讀驗證每一路狀態。
pub async fn verify_all_relays(
    conn: &mut RelayConn,
    target_states: &[bool; RELAY_COUNT]
) -> Result<[bool; RELAY_COUNT], RelayError> {
    conn.write_multiple_coils(0, target_states).await?;
    let coils = conn.read_coils(0, RELAY_COUNT as u16).await?;
    let states: [bool; RELAY_COUNT] = unpack_bits_array(&coils);
    verify_all_channels_state(target_states, &states)?;
    Ok(states)
}

/// 蒐集繼電器狀態（FC01）與數位輸入準位（FC02）／16-bit 計數器（FC04）報表。
pub async fn collect_io_report(conn: &mut RelayConn) -> Result<IoReport, RelayError> {
    let coils = conn.read_coils(0, RELAY_COUNT as u16).await?;
    let mut report = IoReport {
        relays: unpack_bits_array(&coils),
        ..IoReport::default()
    };

    if !conn.config.caps.supports_di {
        report.has_di = false;
        return Ok(report);
    }

    let di_bits = conn.read_discrete_inputs(0, DI_COUNT as u16).await?;
    report.di_levels = unpack_bits_array(&di_bits);

    let counters = conn.read_input_registers(0, DI_COUNT as u16).await?;
    for (dst, &src) in report.di_counters.iter_mut().zip(counters.iter()) {
        *dst = src;
    }

    report.has_di = true;
    Ok(report)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_states_to_bitmask_empty_and_all_off() {
        assert_eq!(states_to_bitmask(&[]), 0x00);
        assert_eq!(states_to_bitmask(&[false, false, false, false]), 0x00);
    }

    #[test]
    fn test_states_to_bitmask_four_relays() {
        assert_eq!(states_to_bitmask(&[true, false, true, false]), 0x05);
        assert_eq!(states_to_bitmask(&[true, true, true, true]), 0x0F);
    }

    #[test]
    fn test_states_to_bitmask_truncates_beyound_8_bits() {
        let states = [
            true, false, false, false, false, false, false, false,
            true, true,
        ];
        assert_eq!(states_to_bitmask(&states), 0x01);
    }

    #[test]
    fn test_unpack_bits_array() {
        let unpacked: [bool; RELAY_COUNT] = unpack_bits_array(&[true, false, true]);
        assert_eq!(unpacked, [true, false, true, false]);

        let overflow: [bool; RELAY_COUNT] =
            unpack_bits_array(&[false, true, false, true, true]);
        assert_eq!(overflow, [false, true, false, true]);
    }

    #[test]
    fn test_verify_single_channel_state_success() {
        let states = [false, true, false, false];
        assert!(verify_single_channel_state(1, true, &states).is_ok());
    }

    #[test]
    fn test_verify_single_channel_state_mismatch() {
        let states = [false, false, false, false];
        let err = verify_single_channel_state(1, true, &states).unwrap_err();
        assert!(matches!(err, RelayError::VerifyFailed(_)));
        assert!(err.to_string().contains("RL2"));
    }

    #[test]
    fn test_verify_single_channel_state_invalid_channel() {
        let states = [false; RELAY_COUNT];
        let err = verify_single_channel_state(RELAY_COUNT, true, &states).unwrap_err();
        assert!(matches!(err, RelayError::InvalidParam(_)));
    }

    #[test]
    fn test_verify_all_channels_state_success() {
        let targets = [true, false, true, false];
        let actuals = [true, false, true, false];
        assert!(verify_all_channels_state(&targets, &actuals).is_ok());
    }

    #[test]
    fn test_verify_all_channels_state_mismatch() {
        let targets = [true, true, true, true];
        let actuals = [true, false, true, false];
        let err = verify_all_channels_state(&targets, &actuals).unwrap_err();
        assert!(matches!(err, RelayError::VerifyFailed(_)));
        assert!(err.to_string().contains("RL2"));
        assert!(err.to_string().contains("RL4"));
    }
}