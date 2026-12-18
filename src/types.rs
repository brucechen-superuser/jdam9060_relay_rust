use thiserror::Error;

/// JDAM-9060D 繼電器輸出通道數（RL1 ~ RL4）
pub const RELAY_COUNT: usize = 4;

/// JDAM-9060D 數位輸入通道數（DI0 ~ DI3）
pub const DI_COUNT: usize = 4;

/// 協定模式切換線圈位址（對應手冊 00257：1 = Modbus RTU，0 = JDAM ASCII）
pub const COIL_PROTOCOL_MODE: u16 = 0x0100;

/// 預設網路目標 IP 與埠號
pub const DEFAULT_TARGET_IP: &str = "192.168.2.1";
pub const DEFAULT_MODBUS_TCP_PORT: u16 = 502;
pub const DEFAULT_TCP_TRANSPARENT_PORT: u16 = 4001;
pub const DEFAULT_BAUDRATE: u32 = 9600;
pub const DEFAULT_SLAVE_ID: u8 = 1;

/// 連線模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum  ConnMode {
    /// USB 序列埠 Modbus RTU
    UsbRtu,
    /// Mode A：TCP 透傳（透過 TCP 傳送 RTU 訊框）
    TcpTransparent,
    /// Mode B：標準 Modbus TCP（MBAP 標頭）
    ModbusTcp,
}

/// 連線能力設定
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// 是否支援讀取數位輸入（FC02 / FC04）
    pub supports_di: bool,
    /// 是否支援讀取韌體版本（0x46:0x20）
    pub supports_fw_version: bool,
    /// 是否支援批次寫入線圈（FC0F）；若為 false 則退化為逐筆 FC05
    pub supports_write_multiple: bool,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            supports_di: true,
            supports_fw_version: true,
            supports_write_multiple: true,
        }
    }
}

impl Capabilities {
    /// Modbus TCP 閘道模式預設能力（僅開放線圈控制，略過 DI、韌體與 FC0F）
    pub fn modbus_tcp_gateway_default() -> Self {
        Self {
            supports_di: false,
            supports_fw_version: false,
            supports_write_multiple: false,
        }
    }
}

/// 模組 I/O 狀態報表
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IoReport {
    /// 4 路繼電器狀態（true = ON，false = OFF）
    pub relays: [bool; RELAY_COUNT],
    /// 是否包含有效的 DI 準位與計數資料
    pub has_di: bool,
    /// 4 路數位輸入即時準位
    pub di_levels: [bool; DI_COUNT],
    /// 4 路數位輸入 16-bit 累計計數器值
    pub di_counters: [u16; DI_COUNT],
}

/// 繼電器控制與通訊錯誤型別
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RelayError {
    #[error("參數無效：{0}")]
    InvalidParam(String),

    #[error("連線失敗：{0}")]
    Connection(String),

    #[error("通訊逾時：{0}")]
    Timeout(String),

    #[error("通訊異常：{0}")]
    Comm(String),

    #[error("目前連線模式不支援此功能：{0}")]
    Unsupported(String),

    #[error("狀態回讀驗證失敗：{0}")]
    VerifyFailed(String),
}
