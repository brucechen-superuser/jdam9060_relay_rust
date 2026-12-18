use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio_modbus::client::{tcp, Context};
use tokio_modbus::prelude::*;
use tokio_serial::SerialPortBuilderExt;
use tokio_serial::SerialStream;

use crate::proto;
use crate::types::{
    Capabilities, ConnMode, RelayError, COIL_PROTOCOL_MODE, DEFAULT_BAUDRATE,
    DEFAULT_SLAVE_ID,
};

/// 連線設定結構體
#[derive(Debug, Clone)]
pub struct ConnConfig {
    pub mode: ConnMode,
    pub target_addr: String,
    pub port: u16,
    pub baudrate: u32,
    pub slave_id: u8,
    pub retries: usize,
    pub retry_delay: Duration,
    pub response_timeout: Duration,
    pub caps: Capabilities,
}

impl ConnConfig {
    /// 建立預設連線設定
    pub fn new(mode: ConnMode, target_addr: impl Into<String>, port: u16) -> Self {
        let (response_timeout, caps) = match mode {
            ConnMode::UsbRtu => (Duration::from_millis(1500), Capabilities::default()),
            ConnMode::TcpTransparent => (Duration::from_millis(2000), Capabilities::default()),
            ConnMode::ModbusTcp => (
                Duration::from_secs(4),
                Capabilities::modbus_tcp_gateway_default(),
            ),
        };

        Self {
            mode,
            target_addr: target_addr.into(),
            port,
            baudrate: DEFAULT_BAUDRATE,
            slave_id: DEFAULT_SLAVE_ID,
            retries: 0,
            retry_delay: Duration::from_millis(150),
            response_timeout,
            caps,
        }
    }
}

/// 底層原始位元組傳輸（用於自訂 0x46:0x20 指令）
enum RawTransport {
    Tcp(TcpStream),
}

impl RawTransport {
    async fn write_and_read_exact_or_timeout(
        &mut self,
        tx: &[u8],
        rx_len: usize,
        io_timeout: Duration,
    ) -> Result<Vec<u8>, RelayError> {
        let mut buf = vec![0u8; rx_len];
        let fut = async {
            match self {
                RawTransport::Tcp(t) => {
                    t.write_all(tx)
                        .await
                        .map_err(|e| RelayError::Comm(format!("寫入 TCP 失敗：{e}")))?;
                    t.flush()
                        .await
                        .map_err(|e| RelayError::Comm(format!("沖刷 TCP 失敗：{e}")))?;
                    t.read_exact(&mut buf)
                        .await
                        .map_err(|e| RelayError::Comm(format!("讀取 TCP 回應失敗：{e}")))?;
                }
            }
            Ok::<Vec<u8>, RelayError>(buf)
        };

        match timeout(io_timeout, fut).await {
            Ok(res) => res,
            Err(_) => Err(RelayError::Timeout(format!(
                "等待原始回應逾時（{} ms）",
                io_timeout.as_millis()
            ))),
        }
    }
}

/// 繼電器連線物件，封裝 `tokio-modbus` Context 與逾時／重試邏輯
pub struct RelayConn {
    pub config: ConnConfig,
    ctx: Option<Context>,
    raw: Option<RawTransport>,
    pending_serial: Option<SerialStream>,
}

impl RelayConn {
    /// 建立新的連線物件（尚未開啟底層連線）
    pub fn new(config: ConnConfig) -> Self {
        Self {
            config,
            ctx: None,
            raw: None,
            pending_serial: None,
        }
    }

    /// 更新能力旗標
    #[allow(dead_code)]
    pub fn set_capabilities(&mut self, caps: Capabilities) {
        self.config.caps = caps;
    }

    /// 若處於 UsbRtu 且尚未掛載 Context，將暫存的單一 SerialStream 交給 tokio-modbus RTU Context
    fn ensure_rtu_context(&mut self) -> Result<(), RelayError> {
        if self.ctx.is_some() {
            return Ok(());
        }
        if let Some(port) = self.pending_serial.take() {
            let slave = Slave(self.config.slave_id);
            self.ctx = Some(tokio_modbus::client::rtu::attach_slave(port, slave));
        }
        Ok(())
    }

    /// 依連線模式開啟底層連線並設定 Slave ID
    pub async fn open(&mut self) -> Result<(), RelayError> {
        let slave = Slave(self.config.slave_id);

        match self.config.mode {
            ConnMode::UsbRtu => {
                let port = tokio_serial::new(&self.config.target_addr, self.config.baudrate)
                    .data_bits(tokio_serial::DataBits::Eight)
                    .parity(tokio_serial::Parity::None)
                    .stop_bits(tokio_serial::StopBits::One)
                    .open_native_async()
                    .map_err(|e| {
                        RelayError::Connection(format!(
                            "無法開啟序列埠 {}：{}",
                            self.config.target_addr, e
                        ))
                    })?;

                self.ctx = None;
                self.raw = None;
                self.pending_serial = Some(port);
                Ok(())
            }
            ConnMode::TcpTransparent => {
                let addr: SocketAddr = format!("{}:{}", self.config.target_addr, self.config.port)
                    .parse()
                    .map_err(|e| RelayError::InvalidParam(format!("無效的位址或埠號：{e}")))?;

                let stream = timeout(self.config.response_timeout, TcpStream::connect(addr))
                    .await
                    .map_err(|_| RelayError::Connection(format!("TCP 透傳連線逾時：{addr}")))?
                    .map_err(|e| RelayError::Connection(format!("TCP 透傳連線失敗（{addr}）：{e}")))?;

                let raw_stream = timeout(self.config.response_timeout, TcpStream::connect(addr))
                    .await
                    .map_err(|_| RelayError::Connection(format!("TCP 原始通道連線逾時：{addr}")))?
                    .map_err(|e| RelayError::Connection(format!("TCP 原始通道連線失敗（{addr}）：{e}")))?;

                let ctx = tokio_modbus::client::rtu::attach_slave(stream, slave);
                self.ctx = Some(ctx);
                self.raw = Some(RawTransport::Tcp(raw_stream));
                Ok(())
            }
            ConnMode::ModbusTcp => {
                let addr: SocketAddr = format!("{}:{}", self.config.target_addr, self.config.port)
                    .parse()
                    .map_err(|e| RelayError::InvalidParam(format!("無效的位址或埠號：{e}")))?;

                let ctx = timeout(self.config.response_timeout, tcp::connect_slave(addr, slave))
                    .await
                    .map_err(|_| RelayError::Connection(format!("Modbus TCP 連線逾時：{addr}")))?
                    .map_err(|e| RelayError::Connection(format!("Modbus TCP 連線失敗（{addr}）：{e}")))?;

                self.ctx = Some(ctx);
                self.raw = None;
                Ok(())
            }
        }
    }

    /// 關閉底層連線並釋放 Context
    pub async fn close(&mut self) -> Result<(), RelayError> {
        if let Some(mut ctx) = self.ctx.take() {
            let _ = ctx.disconnect().await;
        }
        if let Some(mut port) = self.pending_serial.take() {
            let _ = port.shutdown().await;
        }
        if let Some(mut raw) = self.raw.take() {
            match &mut raw {
                RawTransport::Tcp(t) => {
                    let _ = t.shutdown().await;
                }
            }
        }
        Ok(())
    }

    /// 讀取線圈狀態（FC01）
    pub async fn read_coils(&mut self, addr: u16, count: u16) -> Result<Vec<bool>, RelayError> {
        if count == 0 {
            return Err(RelayError::InvalidParam("讀取線圈數量必須大於 0".into()));
        }
        let per_call_timeout = self.config.response_timeout;
        let is_gw = self.config.mode == ConnMode::ModbusTcp;
        let retries = self.config.retries;
        let retry_delay = self.config.retry_delay;

        let mut attempt = 0usize;
        loop {
            self.ensure_rtu_context()?;
            let ctx = self
                .ctx
                .as_mut()
                .ok_or_else(|| RelayError::Connection("連線尚未建立".into()))?;

            let raw_res = timeout(per_call_timeout, ctx.read_coils(addr, count))
                .await
                .map_err(|_| RelayError::Timeout("讀取線圈 (FC01) 逾時".into()));

            let res = match raw_res {
                Ok(r) => map_modbus_result(r, "讀取線圈 (FC01)", is_gw),
                Err(e) => Err(e),
            };

            match res {
                Ok(val) => return Ok(val),
                Err(err) => {
                    let is_timeout = matches!(err, RelayError::Timeout(_));
                    if !is_timeout || attempt >= retries {
                        return Err(err);
                    }
                    attempt += 1;
                    eprintln!(
                        "    [警告] 讀取線圈 (FC01) 逾時，正在重試 ({attempt}/{retries})..."
                    );
                    if !retry_delay.is_zero() {
                        sleep(retry_delay).await;
                    }
                }
            }
        }
    }

    /// 寫入單一線圈狀態（FC05）
    pub async fn write_single_coil(&mut self, addr: u16, turn_on: bool) -> Result<(), RelayError> {
        let per_call_timeout = self.config.response_timeout;
        let is_gw = self.config.mode == ConnMode::ModbusTcp;
        let retries = self.config.retries;
        let retry_delay = self.config.retry_delay;

        let mut attempt = 0usize;
        loop {
            self.ensure_rtu_context()?;
            let ctx = self
                .ctx
                .as_mut()
                .ok_or_else(|| RelayError::Connection("連線尚未建立".into()))?;

            let raw_res = timeout(per_call_timeout, ctx.write_single_coil(addr, turn_on))
                .await
                .map_err(|_| RelayError::Timeout("寫入單一線圈 (FC05) 逾時".into()));

            let res = match raw_res {
                Ok(r) => map_modbus_result(r, "寫入單一線圈 (FC05)", is_gw),
                Err(e) => Err(e),
            };

            match res {
                Ok(()) => return Ok(()),
                Err(err) => {
                    let is_timeout = matches!(err, RelayError::Timeout(_));
                    if !is_timeout || attempt >= retries {
                        return Err(err);
                    }
                    attempt += 1;
                    eprintln!(
                        "    [警告] 寫入單一線圈 (FC05) 逾時，正在重試 ({attempt}/{retries})..."
                    );
                    if !retry_delay.is_zero() {
                        sleep(retry_delay).await;
                    }
                }
            }
        }
    }

    /// 批次寫入多個線圈狀態（FC0F；若能力旗標關閉則退化為逐筆 FC05）
    pub async fn write_multiple_coils(
        &mut self,
        addr: u16,
        values: &[bool],
    ) -> Result<(), RelayError> {
        if values.is_empty() {
            return Err(RelayError::InvalidParam("寫入線圈資料不可為空".into()));
        }

        if !self.config.caps.supports_write_multiple {
            for (offset, &on) in values.iter().enumerate() {
                let coil_addr = addr
                    .checked_add(offset as u16)
                    .ok_or_else(|| RelayError::InvalidParam("線圈位址溢位".into()))?;
                self.write_single_coil(coil_addr, on).await?;
            }
            return Ok(());
        }

        let per_call_timeout = self.config.response_timeout;
        let is_gw = self.config.mode == ConnMode::ModbusTcp;
        let retries = self.config.retries;
        let retry_delay = self.config.retry_delay;

        let mut attempt = 0usize;
        loop {
            self.ensure_rtu_context()?;
            let ctx = self
                .ctx
                .as_mut()
                .ok_or_else(|| RelayError::Connection("連線尚未建立".into()))?;

            let raw_res = timeout(per_call_timeout, ctx.write_multiple_coils(addr, values))
                .await
                .map_err(|_| RelayError::Timeout("批次寫入線圈 (FC0F) 逾時".into()));

            let res = match raw_res {
                Ok(r) => map_modbus_result(r, "批次寫入線圈 (FC0F)", is_gw),
                Err(e) => Err(e),
            };

            match res {
                Ok(()) => return Ok(()),
                Err(err) => {
                    let is_timeout = matches!(err, RelayError::Timeout(_));
                    if !is_timeout || attempt >= retries {
                        return Err(err);
                    }
                    attempt += 1;
                    eprintln!(
                        "    [警告] 批次寫入線圈 (FC0F) 逾時，正在重試 ({attempt}/{retries})..."
                    );
                    if !retry_delay.is_zero() {
                        sleep(retry_delay).await;
                    }
                }
            }
        }
    }

    /// 讀取數位輸入狀態（FC02）
    pub async fn read_discrete_inputs(
        &mut self,
        addr: u16,
        count: u16,
    ) -> Result<Vec<bool>, RelayError> {
        if count == 0 {
            return Err(RelayError::InvalidParam("讀取 DI 數量必須大於 0".into()));
        }
        if !self.config.caps.supports_di {
            return Err(RelayError::Unsupported(
                "目前連線模式不支援讀取 DI 狀態 (FC02)".into(),
            ));
        }

        let per_call_timeout = self.config.response_timeout;
        let is_gw = self.config.mode == ConnMode::ModbusTcp;
        let retries = self.config.retries;
        let retry_delay = self.config.retry_delay;

        let mut attempt = 0usize;
        loop {
            self.ensure_rtu_context()?;
            let ctx = self
                .ctx
                .as_mut()
                .ok_or_else(|| RelayError::Connection("連線尚未建立".into()))?;

            let raw_res = timeout(per_call_timeout, ctx.read_discrete_inputs(addr, count))
                .await
                .map_err(|_| RelayError::Timeout("讀取數位輸入 (FC02) 逾時".into()));

            let res = match raw_res {
                Ok(r) => map_modbus_result(r, "讀取數位輸入 (FC02)", is_gw),
                Err(e) => Err(e),
            };

            match res {
                Ok(val) => return Ok(val),
                Err(err) => {
                    let is_timeout = matches!(err, RelayError::Timeout(_));
                    if !is_timeout || attempt >= retries {
                        return Err(err);
                    }
                    attempt += 1;
                    eprintln!(
                        "    [警告] 讀取數位輸入 (FC02) 逾時，正在重試 ({attempt}/{retries})..."
                    );
                    if !retry_delay.is_zero() {
                        sleep(retry_delay).await;
                    }
                }
            }
        }
    }

    /// 讀取輸入暫存器（FC04，常用於 DI 計數器）
    pub async fn read_input_registers(
        &mut self,
        addr: u16,
        count: u16,
    ) -> Result<Vec<u16>, RelayError> {
        if count == 0 {
            return Err(RelayError::InvalidParam(
                "讀取輸入暫存器數量必須大於 0".into(),
            ));
        }
        if !self.config.caps.supports_di {
            return Err(RelayError::Unsupported(
                "目前連線模式不支援讀取 DI 計數器 (FC04)".into(),
            ));
        }

        let per_call_timeout = self.config.response_timeout;
        let is_gw = self.config.mode == ConnMode::ModbusTcp;
        let retries = self.config.retries;
        let retry_delay = self.config.retry_delay;

        let mut attempt = 0usize;
        loop {
            self.ensure_rtu_context()?;
            let ctx = self
                .ctx
                .as_mut()
                .ok_or_else(|| RelayError::Connection("連線尚未建立".into()))?;

            let raw_res = timeout(per_call_timeout, ctx.read_input_registers(addr, count))
                .await
                .map_err(|_| RelayError::Timeout("讀取輸入暫存器 (FC04) 逾時".into()));

            let res = match raw_res {
                Ok(r) => map_modbus_result(r, "讀取輸入暫存器 (FC04)", is_gw),
                Err(e) => Err(e),
            };

            match res {
                Ok(val) => return Ok(val),
                Err(err) => {
                    let is_timeout = matches!(err, RelayError::Timeout(_));
                    if !is_timeout || attempt >= retries {
                        return Err(err);
                    }
                    attempt += 1;
                    eprintln!(
                        "    [警告] 讀取輸入暫存器 (FC04) 逾時，正在重試 ({attempt}/{retries})..."
                    );
                    if !retry_delay.is_zero() {
                        sleep(retry_delay).await;
                    }
                }
            }
        }
    }

    /// 讀取協定模式（線圈 `0x0100`，`true` 表示 Modbus RTU）
    pub async fn read_protocol_mode(&mut self) -> Result<bool, RelayError> {
        let coils = self.read_coils(COIL_PROTOCOL_MODE, 1).await?;
        Ok(coils.first().copied().unwrap_or(false))
    }

    /// 切換為 Modbus RTU 模式並回讀確認
    pub async fn set_modbus_rtu_mode(&mut self) -> Result<bool, RelayError> {
        self.write_single_coil(COIL_PROTOCOL_MODE, true).await?;
        self.read_protocol_mode().await
    }

    /// 讀取 JDAM 韌體版本（UsbRtu 優先走自訂 0x46:0x20；若已建立 Context 則改讀暫存器 40481..40482）
    pub async fn read_firmware_version(&mut self) -> Result<String, RelayError> {
        if !self.config.caps.supports_fw_version {
            return Err(RelayError::Unsupported(
                "目前連線模式不支援讀取 Firmware 版本 (0x46)".into(),
            ));
        }

        let req = proto::build_firmware_rtu_request(self.config.slave_id);
        let io_timeout = self.config.response_timeout;
        let is_gw = self.config.mode == ConnMode::ModbusTcp;

        if self.config.mode == ConnMode::UsbRtu {
            if let Some(mut port) = self.pending_serial.take() {
                println!("  -> 傳送命令封包給繼電器：");
                println!("    [TX USB] -> {}", proto::format_hex(&req));

                let mut resp = vec![0u8; 8];
                let io_fut = async {
                    port.write_all(&req)
                        .await
                        .map_err(|e| RelayError::Comm(format!("寫入序列埠失敗：{e}")))?;
                    port.flush()
                        .await
                        .map_err(|e| RelayError::Comm(format!("沖刷序列埠失敗：{e}")))?;
                    port.read_exact(&mut resp)
                        .await
                        .map_err(|e| RelayError::Comm(format!("讀取序列埠回應失敗：{e}")))?;
                    Ok::<Vec<u8>, RelayError>(resp)
                };

                let read_res = match timeout(io_timeout, io_fut).await {
                    Ok(r) => r,
                    Err(_) => Err(RelayError::Timeout(format!(
                        "等待韌體版本回應逾時（{} ms）",
                        io_timeout.as_millis()
                    ))),
                };

                let slave = Slave(self.config.slave_id);
                self.ctx = Some(tokio_modbus::client::rtu::attach_slave(port, slave));

                let resp = read_res?;
                println!("  -> 收到繼電器回應封包：");
                println!("    [RX USB] <- {}", proto::format_hex(&resp));
                return proto::parse_fw_version_rtu_response(&resp, is_gw);
            }

            // 若 Context 已接管序列埠，改由 Holding Register 0x01E0 (40481) 讀取 2 words
            self.ensure_rtu_context()?;
            let ctx = self
                .ctx
                .as_mut()
                .ok_or_else(|| RelayError::Connection("連線尚未建立".into()))?;
            let raw_res = timeout(io_timeout, ctx.read_holding_registers(0x01E0, 2))
                .await
                .map_err(|_| RelayError::Timeout("讀取韌體版本暫存器逾時".into()));
            let regs = match raw_res {
                Ok(r) => map_modbus_result(r, "讀取韌體版本 (40481)", is_gw)?,
                Err(e) => return Err(e),
            };
            let lo = regs.first().copied().unwrap_or(0);
            let hi = regs.get(1).copied().unwrap_or(0);
            let b0 = ((lo >> 8) & 0xFF) as u8;
            let b1 = (lo & 0xFF) as u8;
            let b2 = ((hi >> 8) & 0xFF) as u8;
            let b3 = (hi & 0xFF) as u8;
            return Ok(format!(
                "{:X}{:02X}.{:02X} (RAW: {:02X} {:02X} {:02X} {:02X})",
                b1, b2, b3, b0, b1, b2, b3
            ));
        }

        let raw = self.raw.as_mut().ok_or_else(|| {
            RelayError::Unsupported("目前連線模式不支援原始 RTU 自訂指令 (0x46)".into())
        })?;
        let resp = raw
            .write_and_read_exact_or_timeout(&req, 8, io_timeout)
            .await?;
        proto::parse_fw_version_rtu_response(&resp, is_gw)
    }
}

/// 將 `tokio-modbus` 的雙層 `Result<Result<T, ExceptionCode>, std::io::Error>` 轉為 `RelayError`
fn map_modbus_result<T>(
    res: Result<Result<T, tokio_modbus::ExceptionCode>, tokio_modbus::Error>,
    op_name: &str,
    is_gateway: bool,
) -> Result<T, RelayError> {
    match res {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(exc)) => {
            let code: u8 = exc.into();
            if is_gateway && (code == 0x0A || code == 0x0B) {
                Err(RelayError::Timeout(format!(
                    "{op_name} 逾時：WAR0070 後端 JDAM-9060 無回應（異常碼 0x{code:02X}）"
                )))
            } else {
                Err(RelayError::Comm(format!(
                    "{op_name} 失敗：裝置回傳異常碼 0x{code:02X}"
                )))
            }
        }
        Err(modbus_err) => {
            let err_text = modbus_err.to_string();
            if err_text.to_lowercase().contains("timed out") {
                Err(RelayError::Timeout(format!("{op_name} 逾時：{modbus_err}")))
            } else {
                Err(RelayError::Comm(format!("{op_name} 通訊錯誤：{modbus_err}")))
            }
        }
    }
}

/// 針對 `RelayError::Timeout` 執行重試的通用非同步輔助函式
#[allow(dead_code)]
pub async fn run_with_retry<F, Fut, T>(
    retries: usize,
    retry_delay: Duration,
    op_name: &str,
    mut make_future: F,
) -> Result<T, RelayError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, RelayError>>,
{
    let mut attempt = 0usize;
    loop {
        match make_future().await {
            Ok(val) => return Ok(val),
            Err(err) => {
                let is_timeout = matches!(err, RelayError::Timeout(_));
                if !is_timeout || attempt >= retries {
                    return Err(err);
                }
                attempt += 1;
                eprintln!(
                    "    [警告] {op_name} 逾時，正在重試 ({attempt}/{retries})..."
                );
                if !retry_delay.is_zero() {
                    sleep(retry_delay).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;

    #[test]
    fn test_conn_config_defaults_by_mode() {
        let tcp_cfg = ConnConfig::new(ConnMode::ModbusTcp, "192.168.2.1", 502);
        assert_eq!(tcp_cfg.response_timeout, Duration::from_secs(4));
        assert!(!tcp_cfg.caps.supports_di);
        assert!(!tcp_cfg.caps.supports_fw_version);
        assert!(!tcp_cfg.caps.supports_write_multiple);

        let rtu_cfg = ConnConfig::new(ConnMode::UsbRtu, "/dev/cu.usbserial-0001", 0);
        assert_eq!(rtu_cfg.response_timeout, Duration::from_millis(1500));
        assert!(rtu_cfg.caps.supports_di);
        assert!(rtu_cfg.caps.supports_fw_version);
        assert!(rtu_cfg.caps.supports_write_multiple);
    }

    #[test]
    fn test_map_modbus_result_gateway_timeout_and_exception() {
        let gw_timeout: Result<Result<(), tokio_modbus::ExceptionCode>, tokio_modbus::Error> =
            Ok(Err(tokio_modbus::ExceptionCode::Custom(0x0B)));
        let err = map_modbus_result(gw_timeout, "FC01", true).unwrap_err();
        assert!(matches!(err, RelayError::Timeout(_)));

        let normal_exc: Result<Result<(), tokio_modbus::ExceptionCode>, tokio_modbus::Error> =
            Ok(Err(tokio_modbus::ExceptionCode::Custom(0x02)));
        let err = map_modbus_result(normal_exc, "FC01", true).unwrap_err();
        assert!(matches!(err, RelayError::Comm(_)));

        let io_err: Result<Result<(), tokio_modbus::ExceptionCode>, tokio_modbus::Error> =
            Err(std::io::Error::other("broken pipe").into());
        let err = map_modbus_result(io_err, "FC01", true).unwrap_err();
        assert!(matches!(err, RelayError::Comm(_)));
    }

    #[tokio::test]
    async fn test_run_with_retry_recovers_after_timeout() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);

        let result = run_with_retry(2, Duration::from_millis(1), "測試操作", move || {
            let c = Arc::clone(&calls_clone);
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    Err(RelayError::Timeout("模擬逾時".into()))
                } else {
                    Ok(42u16)
                }
            }
        })
        .await;

        assert_eq!(result.unwrap(), 42u16);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn test_run_with_retry_does_not_retry_non_timeout_error() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);

        let result: Result<(), RelayError> =
            run_with_retry(3, Duration::from_millis(1), "測試操作", move || {
                let c = Arc::clone(&calls_clone);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Err(RelayError::Comm("硬體錯誤".into()))
                }
            })
            .await;

        assert!(matches!(result.unwrap_err(), RelayError::Comm(_)));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn test_read_discrete_inputs_respects_capability_flag() {
        let cfg = ConnConfig::new(ConnMode::ModbusTcp, "192.168.2.1", 502);
        let mut conn = RelayConn::new(cfg);

        let err = conn.read_discrete_inputs(0, 4).await.unwrap_err();
        assert!(matches!(err, RelayError::Unsupported(_)));
    }
}
