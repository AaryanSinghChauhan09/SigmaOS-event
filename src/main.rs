#![forbid(unsafe_code)]

//! event — publish/subscribe demo and stats CLI.
use std::env;
use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

fn usage() -> ! {
    eprintln!("usage:");
    eprintln!("  event publish <topic> <payload> [n]   scripted demo with echo subscribers");
    eprintln!(
        "  event repl                               stdin lines 'topic payload' published live"
    );
    eprintln!("  event stats                              bus counters after scripted run");
    std::process::exit(2);
}

fn bus_with_echo() -> (event::EventBus, Arc<Mutex<Vec<String>>>) {
    let bus = event::EventBus::new(128);
    let log = Arc::new(Mutex::new(Vec::new()));
    let log2 = Arc::clone(&log);
    let _sub = bus.subscribe("*", move |e| {
        log2.lock()
            .unwrap()
            .push(format!("#{} {} {}", e.seq, e.topic, e.payload));
    });
    // Keep the subscription alive for the bus lifetime by leaking the handle
    // into the returned closure scope: store it alongside the log.
    std::mem::forget(_sub);
    (bus, log)
}

fn publish(args: &[String]) -> ExitCode {
    if args.len() < 2 {
        usage();
    }
    let n: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3);
    let (bus, log) = bus_with_echo();
    for i in 0..n {
        bus.publish(&args[0], &format!("{}-{i}", args[1]));
    }
    for line in log.lock().unwrap().iter() {
        println!("{line}");
    }
    println!(
        "delivered={} history={}",
        bus.delivered_count(),
        bus.history().len()
    );
    ExitCode::SUCCESS
}

fn repl() -> ExitCode {
    let (bus, log) = bus_with_echo();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    println!("event repl — lines 'topic payload', 'stats', 'history', 'quit'");
    for line in stdin.lock().lines() {
        let line = line.unwrap_or_default();
        let mut it = line.splitn(2, ' ');
        let topic = it.next().unwrap_or("");
        let payload = it.next().unwrap_or("").trim();
        match topic {
            "quit" | "exit" => break,
            "stats" => {
                println!(
                    "subs={} delivered={} history={}",
                    bus.subscriber_count(),
                    bus.delivered_count(),
                    bus.history().len()
                );
            }
            "history" => {
                for e in bus.history() {
                    println!("#{} {} {}", e.seq, e.topic, e.payload);
                }
            }
            "" => {}
            t => {
                bus.publish(t, payload);
            }
        }
        out.flush().ok();
    }
    for line in log.lock().unwrap().iter() {
        println!("{line}");
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("publish") => publish(&args[1..]),
        Some("repl") => repl(),
        Some("stats") => {
            let (bus, _) = bus_with_echo();
            bus.publish("boot", "init");
            println!(
                "subs={} delivered={} history={}",
                bus.subscriber_count(),
                bus.delivered_count(),
                bus.history().len()
            );
            ExitCode::SUCCESS
        }
        _ => usage(),
    }
}
