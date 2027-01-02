//! Hardware timings belong to this engine, never to an input path or drawing ID.
use super::{MAX_SIDE, OVERLAP, WINDOW};
use crate::OcrError;
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

type Factory<T> = Box<dyn FnOnce() -> Result<T, OcrError> + Send>;

enum State<T> {
    Cold(Factory<T>),
    Ready(T, Rates),
    Disabled,
}

struct Rates {
    cpu: f64,
    gpu: f64,
}

impl Rates {
    fn prefer_gpu(&self, work: f64, setup: f64) -> bool {
        // A small margin avoids device changes on measurement noise.
        self.gpu > 0.0 && self.gpu * work + setup < self.cpu * work * 0.90
    }
}

pub(super) struct Adaptive<T> {
    name: &'static str,
    state: Mutex<State<T>>,
    used: AtomicBool,
}

impl<T> Adaptive<T> {
    pub(super) fn new(
        name: &'static str,
        enabled: bool,
        build: impl FnOnce() -> Result<T, OcrError> + Send + 'static,
    ) -> Self {
        Self {
            name,
            state: Mutex::new(if enabled {
                State::Cold(Box::new(build))
            } else {
                State::Disabled
            }),
            used: AtomicBool::new(false),
        }
    }

    pub(super) fn begin_page(&self) {
        self.used.store(false, Ordering::Relaxed);
    }

    pub(super) fn backend(&self) -> &'static str {
        if self.used.load(Ordering::Relaxed) {
            "DirectML"
        } else {
            "CPU"
        }
    }

    // Work is the number of sample-sized units. Keep probes private: callers
    // publish only the complete successful prediction. DirectML needs serialized Run calls.
    pub(super) fn run<R>(
        &self,
        cpu: &T,
        work: f64,
        predict: impl Fn(&T, bool) -> Result<R, OcrError>,
        agrees: impl Fn(&R, &R) -> bool,
    ) -> Result<R, OcrError> {
        let on_cpu = || predict(cpu, false);
        if work < 2.0 {
            return on_cpu();
        }
        let Ok(mut state) = self.state.lock() else {
            return on_cpu();
        };
        let mut setup = 0.0;
        if matches!(*state, State::Cold(_)) {
            // A failed probe leaves this stage disabled until the engine is reloaded.
            let State::Cold(build) = std::mem::replace(&mut *state, State::Disabled) else {
                return on_cpu();
            };
            let start = Instant::now();
            let Ok(reference) = predict(cpu, true) else {
                return on_cpu();
            };
            let cpu_s = start.elapsed().as_secs_f64();
            let start = Instant::now();
            let Ok(gpu) = build() else {
                eprintln!("fastocr_fallback {} init", self.name);
                return on_cpu();
            };
            let Ok(first) = predict(&gpu, true) else {
                eprintln!("fastocr_fallback {} warmup", self.name);
                return on_cpu();
            };
            setup = start.elapsed().as_secs_f64();
            let start = Instant::now();
            let Ok(sample) = predict(&gpu, true) else {
                return on_cpu();
            };
            let gpu_s = start.elapsed().as_secs_f64();
            if !agrees(&reference, &first) || !agrees(&reference, &sample) {
                eprintln!("fastocr_fallback {} sample-mismatch", self.name);
                return on_cpu();
            }
            *state = State::Ready(
                gpu,
                Rates {
                    cpu: cpu_s,
                    gpu: gpu_s,
                },
            );
        }
        let State::Ready(gpu, rates) = &*state else {
            return on_cpu();
        };
        let use_gpu = rates.prefer_gpu(work, setup);
        if std::env::var_os("FASTOCR_TIMING").is_some_and(|v| v == "1") {
            eprintln!(
                "fastocr_select {} units={work:.2} cpu_ms={:.2} gpu_ms={:.2} setup_ms={:.2} selected={}",
                self.name,
                rates.cpu * 1000.,
                rates.gpu * 1000.,
                setup * 1000.,
                if use_gpu { "DirectML" } else { "CPU" }
            );
        }
        if !use_gpu {
            return on_cpu();
        }
        if let Ok(result) = predict(gpu, false) {
            self.used.store(true, Ordering::Relaxed);
            return Ok(result);
        }
        *state = State::Disabled;
        eprintln!("fastocr_fallback {} prediction", self.name);
        on_cpu()
    }
}

/// Count model input tiles after the same long-side cap as DB detection.
pub(super) fn tiles(width: u32, height: u32) -> f64 {
    let ratio = f64::from(MAX_SIDE) / f64::from(width.max(height).max(MAX_SIDE));
    let count = |side: u32| {
        let len = (f64::from(side) * ratio / 32.).round() * 32.;
        ((len - f64::from(OVERLAP)) / f64::from(WINDOW - OVERLAP))
            .ceil()
            .max(1.)
            * (len / f64::from(WINDOW)).min(1.)
    };
    count(width) * count(height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn small_pages_do_not_start_gpu() {
        let s = Adaptive::new("test", true, || panic!("unexpected GPU load"));
        assert_eq!(tiles(1280, 1280), 1.);
        assert_eq!(tiles(11520, 8192), tiles(5760, 4096));
        assert!(tiles(4000, 3000) > tiles(1280, 1280));
        assert_eq!(s.run(&1, 1., |n, _| Ok(*n), PartialEq::eq).ok(), Some(1));
    }

    #[test]
    fn measured_cost_scales_with_work_and_setup() {
        let r = Rates {
            cpu: 0.4,
            gpu: 0.05,
        };
        assert!(!r.prefer_gpu(2., 1.));
        assert!(r.prefer_gpu(10., 1.));
        assert!(r.prefer_gpu(2., 0.));
        assert!(
            !Rates {
                cpu: 0.04,
                gpu: 0.05
            }
            .prefer_gpu(100., 0.)
        );
        assert!(
            !Rates {
                cpu: 0.4,
                gpu: 0.39
            }
            .prefer_gpu(100., 0.)
        );
    }

    #[test]
    fn one_engine_routes_large_and_small_pages_separately() {
        let s = Adaptive::new("test", false, || Ok("gpu"));
        *s.state.lock().unwrap() = State::Ready("gpu", Rates { cpu: 1., gpu: 0.1 });
        let route = |work| {
            s.run(&"cpu", work, |device, _| Ok(*device), PartialEq::eq)
                .ok()
        };
        assert_eq!(route(9.), Some("gpu"));
        assert_eq!(s.backend(), "DirectML");
        s.begin_page();
        assert_eq!(route(1.), Some("cpu"));
        assert_eq!(s.backend(), "CPU");
        assert_eq!(route(12.), Some("gpu"));
    }

    #[test]
    fn mismatch_disables_gpu() {
        let s = Adaptive::new("test", true, || Ok(2));
        assert_eq!(s.run(&1, 20., |n, _| Ok(*n), PartialEq::eq).ok(), Some(1));
        assert!(matches!(*s.state.lock().unwrap(), State::Disabled));
    }

    #[test]
    fn failed_gpu_retries_once_then_stays_on_cpu() {
        let s = Adaptive::new("test", false, || Ok("gpu"));
        *s.state.lock().unwrap() = State::Ready("gpu", Rates { cpu: 1., gpu: 0.1 });
        let calls = RefCell::new(Vec::new());
        for _ in 0..2 {
            let result = s.run(
                &"cpu",
                10.,
                |device, _| {
                    calls.borrow_mut().push(*device);
                    if *device == "gpu" {
                        Err(OcrError::Prediction("lost".into()))
                    } else {
                        Ok(42)
                    }
                },
                PartialEq::eq,
            );
            assert_eq!(result.ok(), Some(42));
        }
        assert_eq!(calls.into_inner(), ["gpu", "cpu", "cpu"]);
        assert!(
            s.run(
                &"cpu",
                2.,
                |_, _| Err::<(), _>(OcrError::Prediction("cpu".into())),
                PartialEq::eq
            )
            .is_err()
        );
    }
}
