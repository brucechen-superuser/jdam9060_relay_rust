use jdam9060_relay::types::{
    ConnMode, RelayError, DEFAULT_MODBUS_TCP_PORT, DEFAULT_TARGET_IP, RELAY_COUNT,
};

pub const PRESSURE_RELAY_COUNT: usize = RELAY_COUNT;
pub const PRESSURE_MAX_FAILS: usize = 512;
pub const PRESSURE_MAX_TXRX: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressureStatus {
    Ok = 0,
    ErrParam = -1,
    ErrConn = -2,
    ErrTimeout = -3,
    ErrComm = -4,
    ErrVerify = -5,
}

impl From<&RelayError> for PressureStatus {
    fn from(err: &RelayError) -> Self {
        match err {
            RelayError::InvalidParam(_) => PressureStatus::ErrParam,
            RelayError::Connection(_) | RelayError::Unsupported(_) => PressureStatus::ErrConn,
            RelayError::Timeout(_) => PressureStatus::ErrTimeout,
            RelayError::Comm(_) => PressureStatus::ErrComm,
            RelayError::VerifyFailed(_) => PressureStatus::ErrVerify,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PressureRelayStat {
    pub on_success: i32,
    pub on_fail: i32,
    pub off_success: i32,
    pub off_fail: i32,
}

#[derive(Debug, Clone)]
pub struct PressureCliOpts {
    pub mode_specified: bool,
    pub mode: ConnMode,
    pub usb_port: String,
    pub ip: String,
    pub port: u16,
    pub has_on_time: bool,
    pub on_time: f64,
    pub has_off_time: bool,
    pub off_time: f64,
}

impl Default for PressureCliOpts {
    fn default() -> Self {
        Self {
            mode_specified: false,
            mode: ConnMode::ModbusTcp,
            usb_port: "/dev/ttyUSB0".to_string(),
            ip: DEFAULT_TARGET_IP.to_string(),
            port: DEFAULT_MODBUS_TCP_PORT,
            has_on_time: false,
            on_time: 3.0,
            has_off_time: false,
            off_time: 2.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PressureLogger {
    pub conn_type: String,
    pub log_dir: String,
    pub log_path: String,
    pub pkt_log_path: String,
    pub on_time: f64,
    pub off_time: f64,
    pub start_monotonic_sec: f64,
    pub last_flush_monotonic_sec: f64,
    pub last_update_ts: String,
    pub total_success: i32,
    pub total_fail: i32,
    pub fail_count: usize,
    pub txrx_count: usize,
    pub txrx_head: usize,
    pub txrx_stored: usize,
    pub rl: [PressureRelayStat; PRESSURE_RELAY_COUNT],
    pub fails: Vec<String>,
    pub txrx_lines: Vec<String>,
}

impl Default for PressureLogger {
    fn default() -> Self {
        Self {
            conn_type: "modbus_tcp".to_string(),
            log_dir: ".".to_string(),
            log_path: String::new(),
            pkt_log_path: String::new(),
            on_time: 3.0,
            off_time: 2.0,
            start_monotonic_sec: 0.0,
            last_flush_monotonic_sec: 0.0,
            last_update_ts: String::new(),
            total_success: 0,
            total_fail: 0,
            fail_count: 0,
            txrx_count: 0,
            txrx_head: 0,
            txrx_stored: 0,
            rl: Default::default(),
            fails: Vec::with_capacity(PRESSURE_MAX_FAILS),
            txrx_lines: vec![String::new(); PRESSURE_MAX_TXRX],
        }
    }
}