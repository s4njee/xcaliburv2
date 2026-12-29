use std::io;
use std::process::Stdio;

pub struct JsonProcess<T> {
    pub updates: async_channel::Receiver<T>,
    child: std::sync::Arc<std::sync::Mutex<std::process::Child>>,
}

impl<T: serde::de::DeserializeOwned + Send + 'static> JsonProcess<T> {
    pub fn start(args: &[&str]) -> io::Result<Self> {
        use std::io::{BufRead, BufReader};
        let mut child = crate::xv_command()
            .args(args)
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let output = child.stdout.take().expect("piped server events");
        let child = std::sync::Arc::new(std::sync::Mutex::new(child));
        let reap = child.clone();
        let (send, updates) = async_channel::bounded(16);
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let Ok(event) = serde_json::from_str(&line) else {
                    break;
                };
                if send.send_blocking(event).is_err() {
                    break;
                }
            }
            send.close();
            let mut child = reap.lock().unwrap();
            let _ = child.kill();
            let _ = child.wait();
        });
        Ok(Self { updates, child })
    }
}

impl<T> Drop for JsonProcess<T> {
    fn drop(&mut self) {
        self.updates.close();
        let _ = self.child.lock().unwrap().kill();
    }
}
