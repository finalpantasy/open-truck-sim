//! A closed-loop hand drive for checks (`OTS_DRIVE_PORT=<port>`, use with `--fixed-step`): a localhost TCP line
//! protocol that plays the player. The game waits between commands, so a slow driver sees a frozen world.
//!
//! `d N STEER THROTTLE BRAKE` runs N frames with those values (steer + is right) and answers with the state line;
//! `k KeyT|KeyE|Space|F12` presses that key and answers after one frame; `r` answers with the shown route's points;
//! `p 0|1` holds the parking brake off or on; `g up|down` taps the range up or down for one frame (two taps at a standstill go from drive to reverse);
//! `q` lets the game run on by itself. The state line is `s time x y z heading speed gear coupled tx tz theading`
//! (heading in degrees, atan2(east x, south z) of the forward axis; speed m/s, negative backwards),
//! then `rpm` and litres of fuel burnt (`-1` without `--rules`), then the throttle, brake and steer the simulation used and its flag bits (1 shifting, 2 parking brake, 4 body on ground).
//! This is not the stock game's input and not the data bus (its socket is read-only).

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;

use winit::keyboard::KeyCode;
use wts_input::Controls;

struct Port {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    left: u32,
    values: [f32; 3],
    reply: bool,
    state: String,
    free: bool,
    /// A gear press for the next frame: +1 up, -1 down.
    gear: i8,
    /// `p 0|1`: the parking brake held at that value every frame (the key toggles the mapper, which a save with the brake set keeps on).
    park: Option<bool>,
}

static PORT: Mutex<Option<Port>> = Mutex::new(None);

/// Opens the port and waits for the driver. Call once before the first frame.
pub fn start() {
    let Some(port) = std::env::var("OTS_DRIVE_PORT").ok().and_then(|p| p.parse::<u16>().ok()) else { return };
    let accept = TcpListener::bind(("127.0.0.1", port)).and_then(|l| {
        println!("drive port: waiting on 127.0.0.1:{port}");
        l.accept()
    });
    match accept.and_then(|(s, _)| Ok((BufReader::new(s.try_clone()?), s))) {
        Ok((reader, writer)) => *PORT.lock().unwrap() = Some(Port { reader, writer, left: 0, values: [0.0; 3], reply: false, state: String::new(), free: false, gear: 0, park: None }),
        Err(e) => eprintln!("drive port: {e}"),
    }
}

fn heading(q: [f32; 4]) -> f32 {
    let f = glam::Quat::from_array(q) * glam::Vec3::NEG_Z;
    f.x.atan2(f.z).to_degrees()
}

/// Keeps what the next answer says.
pub fn observe(time_s: f64, truck: ([f64; 3], [f32; 4], f32, i32, f32, [f32; 3], u32), coupled: bool, trailer: ([f64; 3], [f32; 4])) {
    let Ok(mut g) = PORT.lock() else { return };
    let Some(p) = g.as_mut() else { return };
    let ([x, y, z], q, speed, gear, rpm, pedals, flags) = truck;
    let ([tx, _, tz], tq) = trailer;
    p.state = format!("s {time_s:.3} {x:.2} {y:.2} {z:.2} {:.1} {speed:.2} {gear} {} {tx:.2} {tz:.2} {:.1}", heading(q), u8::from(coupled), heading(tq));
    // Appended for the replay check (wts-replay): engine rpm and litres burnt (-1 without --rules).
    p.state.push_str(&format!(" {rpm:.1} {:.4} {:.3} {:.3} {:.3} {flags}", crate::fly::play::rules_hook::used_liters().unwrap_or(-1.0), pedals[0], pedals[1], pedals[2]));
}

/// The frame's inputs from the driver; returns a key to press, if one was asked.
pub fn apply(c: &mut Controls) -> Option<KeyCode> {
    let Ok(mut g) = PORT.lock() else { return None };
    let p = g.as_mut()?;
    if p.free {
        return None;
    }
    let mut key = None;
    while p.left == 0 {
        if std::mem::take(&mut p.reply) {
            let _ = writeln!(p.writer, "{}", p.state);
        }
        let mut line = String::new();
        if p.reader.read_line(&mut line).unwrap_or(0) == 0 {
            p.free = true;
            return None;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.as_slice() {
            ["d", n, s, t, b] => {
                p.left = n.parse().unwrap_or(1);
                p.values = [s.parse().unwrap_or(0.0), t.parse().unwrap_or(0.0), b.parse().unwrap_or(0.0)];
                p.reply = true;
            }
            ["k", name] => {
                key = match *name {
                    "KeyT" => Some(KeyCode::KeyT),
                    "KeyE" => Some(KeyCode::KeyE),
                    "Space" => Some(KeyCode::Space),
                    "F12" => Some(KeyCode::F12),
                    _ => None,
                };
                p.left = 1;
                p.reply = true;
            }
            ["g", d] => {
                p.gear = if *d == "up" { 1 } else { -1 };
                p.left = 1;
                p.reply = true;
            }
            ["p", v] => {
                p.park = Some(*v == "1");
                p.left = 1;
                p.reply = true;
            }
            ["r"] => {
                let mut out = String::from("r");
                crate::ui::route::with_line(&mut |pts, _, _| pts.iter().for_each(|q| out.push_str(&format!(" {:.1},{:.1}", q[0], q[1]))));
                let _ = writeln!(p.writer, "{out}");
            }
            ["q"] => {
                p.free = true;
                return None;
            }
            _ => {
                let _ = writeln!(p.writer, "? {}", line.trim());
            }
        }
    }
    p.left -= 1;
    c.steer = p.values[0];
    c.throttle = p.values[1];
    c.brake = p.values[2];
    c.gear_up = p.gear > 0;
    c.gear_down = p.gear < 0;
    if let Some(on) = p.park {
        c.parking_brake = on;
    }
    p.gear = 0;
    key
}
