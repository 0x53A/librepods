use clap::{Parser, Subcommand};
use linux_native::{
    control,
    settings::{Command as DeviceCommand, Kind, SETTINGS},
};
#[derive(Parser)]
#[command(about = "Control the LibrePods session service")]
struct Args {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Observed headset status and service diagnostics as JSON.
    Status,
    /// Allow recording applications to activate the high-quality microphone.
    Enable,
    Disable,
    /// Set a headset preference. Use `settings` to list valid values.
    Set {
        name: String,
        value: String,
    },
    Rename {
        name: String,
    },
    /// Ask the headset to resend notifications.
    Refresh,
    Settings,
    /// List already paired devices using BlueZ; never scans or connects.
    Devices,
    /// Inspect one A2DP sink; --apply requests native suspend/renegotiation (brief audio interruption).
    RecoverPlayback {
        #[arg(long)]
        device: bluer::Address,
        /// Explicitly send Suspend. Does not change profiles/defaults or guarantee acoustic recovery.
        #[arg(long)]
        apply: bool,
    },
}
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Args::parse().command {
        Command::Status => println!(
            "{}",
            serde_json::to_string_pretty(&control::client_status().await?)?
        ),
        Command::Enable => control::client_enable(true).await?,
        Command::Disable => control::client_enable(false).await?,
        Command::Set { name, value } => {
            DeviceCommand::setting(&name, &value)?;
            control::client_setting(&name, &value).await?;
            println!("Command sent. Use status/refresh to inspect the headset's reported value.");
        }
        Command::Rename { name } => {
            DeviceCommand::rename(&name)?;
            control::client_rename(&name).await?;
            println!("Rename sent. The headset may report its new name after reconnecting.");
        }
        Command::Refresh => control::client_refresh().await?,
        Command::Settings => {
            for s in SETTINGS {
                println!(
                    "{}: {}",
                    s.name,
                    match s.kind {
                        Kind::Mode => "off | anc | transparency | adaptive",
                        Kind::Toggle => "on | off",
                        Kind::Percent => "0..100 (more noise .. more filtering)",
                        Kind::Cycle =>
                            "comma-separated off,anc,transparency,adaptive; at least two",
                    }
                );
            }
        }
        Command::RecoverPlayback { device, apply } => {
            let result = tokio::task::spawn_blocking(move || {
                linux_native::recovery::inspect_or_recover(&device.to_string(), apply)
            })
            .await??;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Command::Devices => {
            for (address, name) in linux_native::service::paired_devices().await? {
                println!("{address}  {name}");
            }
        }
    }
    Ok(())
}
