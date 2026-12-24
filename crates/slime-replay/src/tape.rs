use crate::error::ReplayError;

pub const TAPE_FORMAT_VERSION: u16 = 1;
pub const MAX_TAPE_EVENTS: usize = 1_000_000;
pub const MAX_TAPE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_STRING_LEN: usize = 65_536;

/// Determinism profile recorded in a `.tape` header.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeterminismProfile {
    Local = 0,
    Portable = 1,
    Presentation = 2,
}

impl DeterminismProfile {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Local),
            1 => Some(Self::Portable),
            2 => Some(Self::Presentation),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Portable => "portable",
            Self::Presentation => "presentation",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "local" => Some(Self::Local),
            "portable" => Some(Self::Portable),
            "presentation" => Some(Self::Presentation),
            _ => None,
        }
    }
}

/// Header metadata pinning a portable `.tape` recording to its exact contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TapeHeader {
    pub version: u16,
    pub schema_hash: u64,
    pub profile: DeterminismProfile,
    pub tick_rate_hz: u32,
    pub seed: u64,
    pub initial_state_hash: u64,
    pub code_identity: String,
    pub asset_identity: String,
}

impl Default for TapeHeader {
    fn default() -> Self {
        Self {
            version: TAPE_FORMAT_VERSION,
            schema_hash: 0,
            profile: DeterminismProfile::Portable,
            tick_rate_hz: 60,
            seed: 0,
            initial_state_hash: 0,
            code_identity: String::new(),
            asset_identity: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssertOp {
    Eq = 0,
    Ne = 1,
    Lt = 2,
    Le = 3,
    Gt = 4,
    Ge = 5,
}

impl AssertOp {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Eq),
            1 => Some(Self::Ne),
            2 => Some(Self::Lt),
            3 => Some(Self::Le),
            4 => Some(Self::Gt),
            5 => Some(Self::Ge),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eq => "eq",
            Self::Ne => "ne",
            Self::Lt => "lt",
            Self::Le => "le",
            Self::Gt => "gt",
            Self::Ge => "ge",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "eq" => Some(Self::Eq),
            "ne" => Some(Self::Ne),
            "lt" => Some(Self::Lt),
            "le" => Some(Self::Le),
            "gt" => Some(Self::Gt),
            "ge" => Some(Self::Ge),
            _ => None,
        }
    }
}

/// Optional embedded assertion stored alongside a recorded `.tape`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TapeAssertion {
    pub name: String,
    pub tick: u32,
    pub field_path: String,
    pub op: AssertOp,
    pub expected_i64: i64,
}

/// Immutable typed input tape using strict 0-based tick indexing:
/// - `tick 0` holds the initial state.
/// - `inputs[0]` transitions state `0 -> 1`.
/// - `inputs[t]` transitions state `t -> t + 1`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tape<I> {
    pub header: TapeHeader,
    pub inputs: Vec<I>,
    pub assertions: Vec<TapeAssertion>,
}

impl<I> Tape<I> {
    pub fn new(header: TapeHeader, inputs: Vec<I>) -> Result<Self, ReplayError> {
        let tape = Self {
            header,
            inputs,
            assertions: Vec::new(),
        };
        tape.validate()?;
        Ok(tape)
    }

    pub fn generate(
        header: TapeHeader,
        len: u32,
        mut f: impl FnMut(u32) -> I,
    ) -> Result<Self, ReplayError> {
        if len as usize > MAX_TAPE_EVENTS {
            return Err(ReplayError::InvalidTape {
                reason: format!("tape length {} exceeds MAX_TAPE_EVENTS ({})", len, MAX_TAPE_EVENTS),
            });
        }
        let mut inputs = Vec::with_capacity(len as usize);
        for t in 0..len {
            inputs.push(f(t));
        }
        Self::new(header, inputs)
    }

    pub fn len(&self) -> u32 {
        self.inputs.len() as u32
    }

    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty()
    }

    /// Returns the input that transitions state `tick -> tick + 1`.
    pub fn input_for_tick(&self, tick: u32) -> Option<&I> {
        self.inputs.get(tick as usize)
    }

    pub fn validate(&self) -> Result<(), ReplayError> {
        if self.header.version != TAPE_FORMAT_VERSION {
            return Err(ReplayError::InvalidTape {
                reason: format!(
                    "unsupported tape version {} (expected {})",
                    self.header.version, TAPE_FORMAT_VERSION
                ),
            });
        }
        if self.header.tick_rate_hz == 0 {
            return Err(ReplayError::InvalidTape {
                reason: "tick_rate_hz must be > 0".into(),
            });
        }
        if self.header.code_identity.len() > MAX_STRING_LEN
            || self.header.asset_identity.len() > MAX_STRING_LEN
        {
            return Err(ReplayError::InvalidTape {
                reason: "header identity string exceeds limit".into(),
            });
        }
        if self.inputs.len() > MAX_TAPE_EVENTS {
            return Err(ReplayError::InvalidTape {
                reason: format!("event count {} exceeds limit {}", self.inputs.len(), MAX_TAPE_EVENTS),
            });
        }
        for a in &self.assertions {
            if a.name.len() > MAX_STRING_LEN || a.field_path.len() > MAX_STRING_LEN {
                return Err(ReplayError::InvalidTape {
                    reason: "assertion string exceeds limit".into(),
                });
            }
            if a.tick as usize > self.inputs.len() {
                return Err(ReplayError::InvalidTape {
                    reason: format!(
                        "assertion `{}` tick {} exceeds final state tick {}",
                        a.name,
                        a.tick,
                        self.inputs.len()
                    ),
                });
            }
        }
        Ok(())
    }

    /// Slices inputs for transitions `[start_tick, end_tick)`.
    pub fn slice(&self, start_tick: u32, end_tick: u32) -> Result<Self, ReplayError>
    where
        I: Clone,
    {
        if start_tick > end_tick || end_tick > self.len() {
            return Err(ReplayError::InvalidTick {
                tick: end_tick.max(start_tick),
                max: self.len(),
            });
        }
        Ok(Self {
            header: self.header.clone(),
            inputs: self.inputs[start_tick as usize..end_tick as usize].to_vec(),
            assertions: Vec::new(),
        })
    }

    /// Replaces the input at `tick` (transition `tick -> tick + 1`).
    pub fn with_replaced_input(&self, tick: u32, value: I) -> Result<Self, ReplayError>
    where
        I: Clone,
    {
        if tick >= self.len() {
            return Err(ReplayError::InvalidTick {
                tick,
                max: self.len().saturating_sub(1),
            });
        }
        let mut next = self.clone();
        next.inputs[tick as usize] = value;
        Ok(next)
    }

    /// Shifts all inputs matching `is_target` together by signed `delta` ticks.
    /// Rejects any shift that would push an active input outside `0..len` or collide
    /// with a non-target active input (breaking ordering).
    pub fn shift(
        &self,
        is_target: impl Fn(&I) -> bool,
        is_neutral: impl Fn(&I) -> bool,
        neutral: I,
        delta: i64,
    ) -> Result<Self, ReplayError>
    where
        I: Clone,
    {
        let len = self.inputs.len() as i64;
        let mut moved: Vec<(usize, I)> = Vec::new();
        let mut out = self.inputs.clone();

        for (i, item) in self.inputs.iter().enumerate() {
            if is_target(item) {
                let dst = i as i64 + delta;
                if dst < 0 || dst >= len {
                    return Err(ReplayError::InvalidShift {
                        reason: format!(
                            "shifting tick {} by {} lands at tick {} outside 0..{}",
                            i, delta, dst, len
                        ),
                    });
                }
                moved.push((dst as usize, item.clone()));
                out[i] = neutral.clone();
            }
        }
        for (dst, val) in moved {
            if !is_neutral(&out[dst]) {
                return Err(ReplayError::InvalidShift {
                    reason: format!("shifted input collides with existing event at tick {}", dst),
                });
            }
            out[dst] = val;
        }
        Ok(Self {
            header: self.header.clone(),
            inputs: out,
            assertions: self.assertions.clone(),
        })
    }
}
