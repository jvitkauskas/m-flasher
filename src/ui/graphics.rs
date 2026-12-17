//! Window startup on Windows. Keep Direct3D first (#57), but let OpenGL
//! handle machines where even software Direct3D fails (#71).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backend {
    Direct3D,
    Warp,
    OpenGl,
}

impl Backend {
    fn name(self) -> &'static str {
        match self {
            Self::Direct3D => "Direct3D 12",
            Self::Warp => "Software Direct3D 12 (WARP)",
            Self::OpenGl => "OpenGL",
        }
    }
}

struct Failure {
    message: String,
    retry: bool,
}

fn try_renderers(
    software_only: bool,
    mut open: impl FnMut(Backend, &[String]) -> Result<(), Failure>,
) -> Result<(), String> {
    use Backend::*;
    let attempts: &[Backend] = if software_only { &[Warp] } else { &[Direct3D, Warp, OpenGl] };
    let mut failures = Vec::new();
    for &backend in attempts {
        match open(backend, &failures) {
            Ok(()) => return Ok(()),
            Err(error) => {
                failures.push(format!("{} failed: {}", backend.name(), error.message));
                if !error.retry {
                    break;
                }
            }
        }
    }
    Err(failures.join("\n\n"))
}

// wgpu logs the failing DX12 call or shader error before returning the
// generic "Parent device is lost". Keep just the startup errors in memory.
struct GraphicsLog(std::sync::Mutex<Vec<String>>);

static LOG: GraphicsLog = GraphicsLog(std::sync::Mutex::new(Vec::new()));

impl GraphicsLog {
    fn panic_message(&self, backend: Backend, failures: &[String], info: impl std::fmt::Display) -> String {
        let mut message = format!("{} failed during startup: {info}", backend.name());
        // A panic can happen while logging. Never block the panic hook on
        // this lock or panic again if it was poisoned.
        if let Ok(details) = self.0.try_lock() {
            for detail in details.iter() {
                message.push('\n');
                message.push_str(detail);
            }
        }
        for failure in failures {
            message.push_str("\n\n");
            message.push_str(failure);
        }
        message
    }
}

// wgpu can panic in Surface::configure before eframe returns a Result.
// The release build aborts, so this is our last chance to show the error.
// Only replace the panic hook while the renderer is starting.
fn startup_hook(backend: Backend, failures: &[String], show: fn(&str)) -> impl FnOnce() {
    let previous = std::panic::take_hook();
    let history = failures.to_vec();
    std::panic::set_hook(Box::new(move |info| {
        show(&LOG.panic_message(backend, &history, info));
    }));
    move || std::panic::set_hook(previous)
}

#[cfg(windows)]
impl log::Log for GraphicsLog {
    fn enabled(&self, meta: &log::Metadata<'_>) -> bool {
        meta.level() == log::Level::Error && meta.target().starts_with("wgpu")
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let mut messages = self.0.lock().unwrap();
            if messages.len() < 4 {
                messages.push(record.args().to_string().chars().take(512).collect());
            }
        }
    }

    fn flush(&self) {}
}

#[cfg(windows)]
pub(super) fn run() -> Result<(), String> {
    let logging = log::set_logger(&LOG).is_ok();
    let software = std::env::var("MFLASHER_SOFTWARE_DRAWING").is_ok_and(|v| !v.is_empty() && v != "0");

    // eframe reuses its event loop. Retry only before App::new has started
    // the controller and its device scanner, never after a running app fails.
    try_renderers(software, |backend, failures| {
        let mut options = super::window_options();
        options.renderer = match backend {
            Backend::OpenGl => eframe::Renderer::Glow,
            Backend::Direct3D | Backend::Warp => {
                options.wgpu_options = wgpu_options(backend == Backend::Warp);
                eframe::Renderer::Wgpu
            }
        };
        if logging {
            log::set_max_level(log::LevelFilter::Error);
        }
        let mut startup = Some(startup_hook(backend, failures, crate::window_error));
        let result = eframe::run_native("M-Flasher", options, Box::new(|cc| {
            if let Some(restore) = startup.take() {
                restore();
            }
            if logging {
                log::set_max_level(log::LevelFilter::Off);
            }
            let app = super::App::new(cc);
            for failure in failures {
                app.ctl.log(failure.clone());
            }
            let diagnostic = std::env::var("WGPU_VALIDATION_INDIRECT_CALL").as_deref() == Ok("0");
            if diagnostic {
                app.ctl.log("Graphics diagnostic: WGPU_VALIDATION_INDIRECT_CALL=0 requested for wgpu startup".into());
            }
            if !failures.is_empty() || software || diagnostic {
                app.ctl.log(format!("Drawing the window with {}", backend.name()));
            }
            Ok(Box::new(app))
        }));
        // If the app creator never ran, restore the hook before retrying.
        let started = startup.is_none();
        if let Some(restore) = startup {
            restore();
        }
        result.map_err(|error| {
            let mut message = error.to_string();
            for detail in LOG.0.lock().unwrap().drain(..) {
                message.push('\n');
                message.push_str(&detail);
            }
            Failure { message, retry: !started && matches!(error, eframe::Error::Wgpu(_)) }
        })
    })
}

/// Prefer the integrated GPU or explicitly request WARP. Use Windows' own
/// compiler to avoid searching for dxcompiler.dll. Keep wgpu's environment
/// overrides, including WGPU_VALIDATION_INDIRECT_CALL for diagnostics.
#[cfg(windows)]
fn wgpu_options(software: bool) -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu;
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::DX12);
    setup.instance_descriptor.backend_options.dx12.shader_compiler =
        wgpu::Dx12Compiler::from_env().unwrap_or(wgpu::Dx12Compiler::Fxc);
    setup.power_preference = wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::LowPower);
    if software {
        // Windows 10 (1709 or newer) and 11 have it, listed as a CPU adapter
        setup.native_adapter_selector = Some(std::sync::Arc::new(|adapters: &[wgpu::Adapter], _: Option<&wgpu::Surface<'_>>| {
            adapters.iter().find(|a| a.get_info().device_type == wgpu::DeviceType::Cpu).cloned()
                .ok_or_else(|| "Windows' software Direct3D 12 (WARP) was not found".to_string())
        }));
    }
    WgpuConfiguration { wgpu_setup: WgpuSetup::CreateNew(setup), ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::{Backend::*, Failure, GraphicsLog, LOG, startup_hook, try_renderers};

    #[test]
    fn startup_panic_reports_the_renderer_and_restores_the_hook() {
        // Panic hooks are process-wide. Keep the simulated failure away from
        // tests running in parallel and never open a real Windows dialog.
        const CHILD: &str = "MFLASHER_TEST_STARTUP_PANIC";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("startup_panic_reports_the_renderer_and_restores_the_hook")
                .env(CHILD, "1").output().unwrap();
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stdout));
            return;
        }

        static REPORT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
        LOG.0.lock().unwrap().push("DXGI failure".into());
        let failures = ["Direct3D 12 failed: device lost".into()];
        let restore = startup_hook(Warp, &failures, |message| {
            *REPORT.lock().unwrap() = message.to_owned();
        });
        let _ = std::panic::catch_unwind(|| panic!("Surface::configure"));
        restore();
        let _ = std::panic::catch_unwind(|| panic!("after startup"));
        let report = REPORT.lock().unwrap();
        assert!(report.contains("WARP") && report.contains("Surface::configure"));
        assert!(report.contains("DXGI failure") && report.contains("Direct3D 12 failed: device lost"));
        assert!(!report.contains("after startup"));
    }

    #[test]
    fn startup_panic_does_not_wait_for_the_graphics_log() {
        let log = GraphicsLog(std::sync::Mutex::new(Vec::new()));
        let _lock = log.0.lock().unwrap();
        let report = log.panic_message(OpenGl, &[], "no context");
        assert!(report.contains("OpenGL") && report.contains("no context"));
    }

    fn lost() -> Failure {
        Failure { message: "Parent device is lost".into(), retry: true }
    }

    #[test]
    fn stops_at_the_first_working_renderer() {
        for (index, working) in [Direct3D, Warp, OpenGl].into_iter().enumerate() {
            let mut tried = Vec::new();
            try_renderers(false, |backend, failures| {
                assert_eq!(failures.len(), tried.len());
                tried.push(backend);
                if backend == working { Ok(()) } else { Err(lost()) }
            }).unwrap();
            assert_eq!(tried, [Direct3D, Warp, OpenGl][..=index]);
        }
    }

    #[test]
    fn all_errors_reach_the_dialog() {
        let error = try_renderers(false, |backend, _| match backend {
            Direct3D | Warp => Err(lost()),
            OpenGl => Err(Failure { message: "no context".into(), retry: false }),
        }).unwrap_err();
        assert_eq!(error.matches("Parent device is lost").count(), 2);
        assert!(error.contains("WARP"));
        assert!(error.ends_with("OpenGL failed: no context"));
    }

    #[test]
    fn respects_forced_software_and_stops_on_other_errors() {
        let error = try_renderers(true, |backend, _| {
            assert_eq!(backend, Warp);
            Err(lost())
        }).unwrap_err();
        assert!(error.contains("WARP"));

        let error = try_renderers(false, |backend, _| {
            assert_eq!(backend, Direct3D);
            Err(Failure { message: "window creation".into(), retry: false })
        }).unwrap_err();
        assert!(error.contains("window creation"));
    }
}
