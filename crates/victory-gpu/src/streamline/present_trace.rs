//! One row for every real host Present. SL's count describes what the driver
//! presented since its previous state query and can differ from the requested multiplier.
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

struct Output {
    stream: BufWriter<File>,
    flushed: Instant,
    failed: bool,
}

fn output() -> Option<&'static Mutex<Output>> {
    static OUTPUT: OnceLock<Option<Mutex<Output>>> = OnceLock::new();
    OUTPUT.get_or_init(|| {
        let path = std::env::var_os("VICTORY_GPU_PRESENT_TRACE")?;
        let file = OpenOptions::new().create_new(true).write(true).open(&path);
        let mut stream = match file {
            Ok(file) => BufWriter::with_capacity(32 * 1024, file),
            Err(error) => {
                tracing::warn!(?path, %error, "cannot open GPU present trace");
                return None;
            }
        };
        if let Err(error) = writeln!(stream, "qpc,game_frame,fg_on,sl_result,sl_status,shown,present_hr")
            .and_then(|_| stream.flush())
        {
            tracing::warn!(?path, %error, "cannot write GPU present trace header");
            return None;
        }
        Some(Mutex::new(Output { stream, flushed: Instant::now(), failed: false }))
    }).as_ref()
}

pub(super) struct Sample {
    out: &'static Mutex<Output>,
    tick: i64,
    frame: u64,
    present_hr: i32,
    state: Option<(i32, u32, u32)>,
}

impl Sample {
    pub(super) fn begin(frame: u64, present_hr: i32) -> Option<Self> {
        let out = output()?;
        let mut tick = 0;
        // SAFETY: QPC writes one live i64. The benchmark uses the same Windows clock.
        unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut tick) };
        Some(Self { out, tick, frame, present_hr, state: None })
    }

    pub(super) fn state(&mut self, result: i32, status: u32, shown: u32) {
        self.state = Some((result, status, shown));
    }

    fn write(&self, out: &mut Output) -> io::Result<()> {
        let (qpc, frame, hr) = (self.tick, self.frame, self.present_hr);
        match self.state {
            Some((0, status, shown)) => writeln!(out.stream, "{qpc},{frame},1,0,{status},{shown},{hr}")?,
            Some((code, _, _)) => writeln!(out.stream, "{qpc},{frame},1,{code},,,{hr}")?,
            None => writeln!(out.stream, "{qpc},{frame},0,,,,{hr}")?,
        }
        if out.flushed.elapsed() >= Duration::from_secs(1) {
            out.stream.flush()?;
            out.flushed = Instant::now();
        }
        Ok(())
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        if !out.failed && let Err(error) = self.write(&mut out) {
            out.failed = true;
            tracing::warn!(%error, "GPU present trace write failed");
        }
    }
}
