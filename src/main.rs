mod cli;

use std::process::ExitCode;

use clap::Parser;
use cli::{run_command, Cli, Commands};
use rgb_controller_msi_creator_a16::driver::MsiKeyboardDriver;
#[cfg(not(target_os = "windows"))]
use rgb_controller_msi_creator_a16::transport::NusbTransport;
#[cfg(target_os = "windows")]
use rgb_controller_msi_creator_a16::transport::WindowsHidTransport;
use rgb_controller_msi_creator_a16::transport::{HidControlTransport, MockTransport};

fn execute_with_transport<T: HidControlTransport>(transport: T, command: &Commands) -> ExitCode {
    let mut driver = MsiKeyboardDriver::new(transport);
    if let Err(e) = run_command(&mut driver, command) {
        eprintln!("USB communication error while executing '{command}': {e}");
        return ExitCode::FAILURE;
    }
    println!("Successfully executed command '{command}' on MSI RGB Keyboard (0x1462:0x1565).");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    if cli.dry_run {
        let mut driver = MsiKeyboardDriver::new(MockTransport::new());
        if let Err(e) = run_command(&mut driver, &cli.command) {
            eprintln!("Driver error during dry-run: {e}");
            return ExitCode::FAILURE;
        }
        println!(
            "Dry-run completed for command '{}': recorded {} USB control operations ({} SET_REPORTs).",
            cli.command,
            driver.transport().operations.len(),
            driver.transport().set_reports().len()
        );
        for (idx, (w_value, payload)) in driver.transport().set_reports().iter().enumerate() {
            println!(
                "  SET_REPORT #{idx} (wValue=0x{w_value:04x}): {:02x?}",
                &payload[..24]
            );
        }
        return ExitCode::SUCCESS;
    }

    #[cfg(target_os = "windows")]
    let open_result = WindowsHidTransport::open();
    #[cfg(not(target_os = "windows"))]
    let open_result = NusbTransport::open();

    match open_result {
        Ok(transport) => execute_with_transport(transport, &cli.command),
        Err(e) => {
            eprintln!("Failed to open USB device: {e}");
            eprintln!("Tip: Pass `--dry-run` to test command payload generation without hardware.");
            ExitCode::FAILURE
        }
    }
}
