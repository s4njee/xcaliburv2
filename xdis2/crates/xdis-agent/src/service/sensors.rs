//! A slow custom sensor never delays an agent's work or retains an old reading.

use std::io::{self, Read};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use nix::fcntl::{FcntlArg, OFlag, fcntl};
use x_process::ProcessGroup;
use xdis_wire::SensorReading;

const MAX_OUTPUT: usize = 8 * 1024;
const LIMIT: Duration = Duration::from_millis(800);

#[derive(Default)]
pub(super) struct Sampler {
    sensors: Vec<Sensor>,
}

struct Sensor {
    command: Vec<String>,
    reading: Option<mpsc::Receiver<Option<SensorReading>>>,
}

impl Sampler {
    pub fn configure(&mut self, commands: Vec<Vec<String>>) {
        self.sensors = commands
            .into_iter()
            .take(32)
            .map(|command| Sensor {
                command,
                reading: None,
            })
            .collect();
    }

    pub fn sample(&mut self) -> Vec<SensorReading> {
        let mut samples = Vec::new();
        for sensor in &mut self.sensors {
            if let Some(reading) = &sensor.reading {
                match reading.try_recv() {
                    Ok(Some(sample)) => samples.push(sample),
                    Err(mpsc::TryRecvError::Empty) => continue,
                    _ => {}
                }
            }
            let (send, receive) = mpsc::sync_channel(1);
            let command = sensor.command.clone();
            std::thread::spawn(move || {
                let _ = send.send(read(&command).ok());
            });
            sensor.reading = Some(receive);
        }
        samples
    }
}

fn read(command: &[String]) -> io::Result<SensorReading> {
    let Some((program, args)) = command.split_first() else {
        return Err(io::Error::other("empty sensor command"));
    };
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let (group, mut child) = ProcessGroup::spawn(&mut cmd)?;
    let mut stdout = child.stdout.take().expect("piped sensor stdout");
    let deadline = Instant::now() + LIMIT;
    let mut buffer = Vec::new();
    let result = (|| -> io::Result<SensorReading> {
        let flags = OFlag::from_bits_truncate(fcntl(&stdout, FcntlArg::F_GETFL)?);
        fcntl(&stdout, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
        loop {
            let status = child.try_wait()?;
            match stdout
                .by_ref()
                .take((MAX_OUTPUT + 1 - buffer.len()) as u64)
                .read_to_end(&mut buffer)
            {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
            if buffer.len() > MAX_OUTPUT {
                return Err(io::Error::other("sensor output exceeds 8 KiB"));
            }
            if let Some(status) = status {
                if !status.success() {
                    return Err(io::Error::other("sensor command failed"));
                }
                let value: SensorReading = serde_json::from_slice(&buffer)?;
                if !value.value.is_finite()
                    || value.label.is_empty()
                    || value.label.len() > 80
                    || value.unit.len() > 16
                {
                    return Err(io::Error::other("invalid sensor reading"));
                }
                return Ok(value);
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "sensor timed out"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    })();
    if child.try_wait()?.is_none() {
        group.abort();
        child.wait()?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_readings_are_bounded() {
        let read_shell = |cmd: &str| read(&["/bin/sh".into(), "-c".into(), cmd.into()]);
        let value = read_shell("printf '%s' '{\"label\":\"Power\",\"value\":21.5,\"unit\":\"W\"}'")
            .unwrap();
        assert_eq!(
            (value.label.as_str(), value.value, value.unit.as_str()),
            ("Power", 21.5, "W")
        );
        assert!(read_shell("printf invalid").is_err());
        assert_eq!(
            read_shell("sleep 30").unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }
}
