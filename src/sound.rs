//! Playing what a machine elsewhere plays. The helper has the connection to the
//! mixer of this computer (PipeWire or PulseAudio); it reads the sound from a
//! pipe. What does not fit is dropped: sound that is late is worse than a gap.

use std::io::Write;
use std::process::{Child, Command, Stdio};

pub struct Sound {
    child: Child,
    /// loudness of each channel, 65535 is all
    volume: Vec<u16>,
    muted: bool,
}

impl Sound {
    /// 16 bits a sample, little-endian.
    pub fn start(rate: u32, channels: u32, name: &str) -> Result<Sound, String> {
        if !(8000..=192_000).contains(&rate) || !(1..=8).contains(&channels) {
            return Err("the machine plays in a way that is not known".into());
        }
        let child = Command::new(crate::host::helper()).args(["sound", &rate.to_string(), &channels.to_string(), name]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().map_err(|e| e.to_string())?;
        let pipe = child.stdin.as_ref().ok_or("no pipe")?;
        // 85 ms at most wait in the pipe
        let _ = rustix::pipe::fcntl_setpipe_size(pipe, 16384);
        rustix::io::ioctl_fionbio(pipe, true).map_err(|e| e.to_string())?;
        Ok(Sound { child, volume: vec![], muted: false })
    }

    pub fn set_volume(&mut self, v: Vec<u16>) {
        self.volume = v;
    }

    pub fn mute(&mut self, on: bool) {
        self.muted = on;
    }

    pub fn play(&mut self, data: &[u8]) {
        let quiet = self.muted || self.volume.iter().any(|v| *v != u16::MAX);
        let changed = quiet.then(|| louder(data, if self.muted { &[0] } else { &self.volume }));
        let data = changed.as_deref().unwrap_or(data);
        if let Some(p) = self.child.stdin.as_mut() {
            // (whole pieces up to 4096 bytes go in or not at all, so that left
            // stays left)
            for part in data.chunks(3840) {
                if p.write(part).is_err() {
                    break;
                }
            }
        }
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        // the helper plays what it has and ends; somebody has to collect it
        drop(self.child.stdin.take());
        if let Some(p) = rustix::process::Pid::from_raw(self.child.id() as i32) {
            std::thread::spawn(move || rustix::process::waitpid(Some(p), rustix::process::WaitOptions::empty()));
        }
    }
}

fn louder(data: &[u8], volume: &[u16]) -> Vec<u8> {
    data.chunks_exact(2).enumerate().flat_map(|(i, s)| ((i16::from_le_bytes([s[0], s[1]]) as i64 * volume[i % volume.len()] as i64 / 65535) as i16).to_le_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudness() {
        let d: Vec<u8> = [1000i16, -1000, 30000, -32768].iter().flat_map(|s| s.to_le_bytes()).collect();
        let n = |v: Vec<u8>| v.chunks(2).map(|s| i16::from_le_bytes([s[0], s[1]])).collect::<Vec<_>>();
        assert_eq!(n(louder(&d, &[65535, 0])), [1000, 0, 30000, 0]);
        assert_eq!(n(louder(&d, &[0])), [0; 4]);
        assert!(Sound::start(1, 2, "x").is_err() && Sound::start(48000, 0, "x").is_err());
    }
}
