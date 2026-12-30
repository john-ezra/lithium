//! Measures what the daemon's storage writes to disk against what it keeps, with a real daemon serving a real client.
//!
//! On Tokio's paused clock, so a reply streams at a real agent's pace while a load of many minutes runs in seconds.
//!
//! The directory must be on a disk: the kernel counts no writes for a file in memory, such as on tmpfs.

use lithium_protocol::{
    Attachment, ClientLine, ClientMessage, DaemonLine, Hello, Home, ItemKind, RequestId, SendId, Streamed, Thread,
    ThreadEvent, ThreadUpdate, decode, encode, request,
};
use lithiumd::{Agent, Agents, Git, LocalSocket, Store, Terminals, TestAgent, Turn, TurnFuture, TurnStart, serve};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Linux's default `vm.dirty_expire_centisecs`.
const WRITEBACK: Duration = Duration::from_secs(30);

fn main() -> ExitCode {
    let Some(parent) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("measure: name a directory on a disk to keep the measured state in, as in: measure target");
        return ExitCode::FAILURE;
    };
    let root = parent.join(format!("lithium-measure-{}", std::process::id()));
    println!("Bytes written to disk are {}.\n", counter::DESCRIPTION);
    let loads = [
        Load {
            name: "built-in",
            description: "The built-in test agent, 100 turns of its one short reply streamed a word every 40 ms",
            agent: || Box::new(TestAgent::default()),
            turns: 100,
        },
        Load {
            name: "working",
            description: "A working agent, 40 turns of long replies streamed at 65 pieces a second, with long outputs every third turn, short ones every fourth, and one of three screenshots every fifth",
            agent: || Box::new(Working::default()),
            turns: 40,
        },
    ];
    for Load { name, description, agent, turns } in loads {
        let directory = root.join(name);
        let measured = measure(&directory, Agents::new().register(name, move |_, _| agent()), name, turns);
        let _ = std::fs::remove_dir_all(&directory);
        match measured {
            Ok(measurement) => measurement.print(description),
            Err(error) => {
                eprintln!("measure: the {name} load failed: {error}");
                let _ = std::fs::remove_dir_all(&root);
                return ExitCode::FAILURE;
            }
        }
    }
    let _ = std::fs::remove_dir_all(&root);
    ExitCode::SUCCESS
}

struct Load {
    name: &'static str,
    description: &'static str,
    agent: fn() -> Box<dyn Agent>,
    turns: usize,
}

struct Measurement {
    /// On the paused clock: how long the load would take in use.
    lasted: Duration,
    written: u64,
    thread_files: u64,
    content_files: u64,
    content_count: usize,
    kept: u64,
    text: u64,
    referred: u64,
}

impl Measurement {
    fn print(&self, description: &str) {
        let per = |numerator: u64, denominator: u64| numerator as f64 / denominator.max(1) as f64;
        println!("{description}:");
        println!("  conversation text   {:>11} bytes   what was typed and replied, and outputs kept inline", self.text);
        println!(
            "  thread file         {:>11} bytes   {:.2} bytes per byte of text",
            self.thread_files,
            per(self.thread_files, self.text)
        );
        println!(
            "  content files       {:>11} bytes   {} files, for {} bytes referred to",
            self.content_files, self.content_count, self.referred
        );
        println!("  kept on disk        {:>11} bytes", self.kept);
        println!(
            "  written to disk     {:>11} bytes   {:.2} bytes per byte kept",
            self.written,
            per(self.written, self.kept)
        );
        let minutes = self.lasted.as_secs_f64() / 60.0;
        let hourly = self.written as f64 / 1e6 / (minutes / 60.0);
        println!("  over                {minutes:>11.1} minutes   {hourly:.1} MB written an hour");
        if self.written == 0 {
            println!(
                "  Nothing was counted as written: the directory is on a file system kept in memory, such as tmpfs."
            );
        }
        println!();
    }
}

fn measure(directory: &Path, agents: Agents, agent: &str, turns: usize) -> std::io::Result<Measurement> {
    let socket_path = std::env::temp_dir().join(format!("lithium-measure-{}.sock", std::process::id()));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build()?;
    let before = counter::bytes_written()?;
    let store = Store::open(directory)?;
    let state = Home::at(directory).userdata();
    // Canonical, as the daemon names a folder; the store has made the directory by now.
    let folder = lithium_protocol::canonical(directory)?;
    let (thread, lasted) = runtime.block_on(async {
        let started = tokio::time::Instant::now();
        let socket = LocalSocket::bind(&socket_path)?;
        let daemon = tokio::spawn(serve(
            socket,
            store.clone(),
            agents,
            Git::installed(),
            Terminals::login(),
            Vec::new(),
            lithiumd::SleepRequests::Disabled,
        ));
        let writeback = tokio::spawn(write_back(state.join("threads")));
        let thread = converse(&socket_path, agent, &folder, turns).await;
        daemon.abort();
        writeback.abort();
        Ok::<_, std::io::Error>((thread?, started.elapsed()))
    })?;
    store.close();
    drop(runtime);
    drop(store);
    let written = counter::bytes_written()? - before;

    let size_of = |directory: PathBuf| -> std::io::Result<(u64, usize)> {
        let mut total = (0, 0);
        for entry in std::fs::read_dir(directory)? {
            total = (total.0 + entry?.metadata()?.len(), total.1 + 1);
        }
        Ok(total)
    };
    let (thread_files, _) = size_of(state.join("threads"))?;
    let (content_files, content_count) = size_of(state.join("content"))?;
    let mut text = 0;
    let mut referred = 0;
    let mut distinct = HashSet::new();
    for item in &thread.items {
        text += item.text.len() as u64;
        for attachment in &item.attachments {
            match attachment {
                Attachment::Inline { text: inline, .. } => text += inline.len() as u64,
                Attachment::Stored { sha256, size, .. } | Attachment::File { sha256, size, .. } => {
                    referred += size;
                    distinct.insert(*sha256);
                }
            }
        }
    }
    assert_eq!(distinct.len(), content_count, "not one file for each distinct content");
    let kept = thread_files + content_files + std::fs::metadata(state.join("lock"))?.len();
    Ok(Measurement { lasted, written, thread_files, content_files, content_count, kept, text, referred })
}

/// Stands in for the kernel's writeback, which runs on the real clock and so never falls due on the paused one. Each
/// writeback makes the next append dirty a file's last pages again.
async fn write_back(threads: PathBuf) {
    loop {
        tokio::time::sleep(WRITEBACK).await;
        for entry in std::fs::read_dir(&threads).expect("read the thread files").flatten() {
            std::fs::File::open(entry.path()).and_then(|file| file.sync_data()).expect("sync a thread file");
        }
    }
}

async fn converse(socket: &Path, agent: &str, folder: &Path, turns: usize) -> std::io::Result<Thread> {
    let (reader, mut writer) = lithium_local::split(lithium_local::connect(socket).await?);
    let mut lines = BufReader::new(reader).lines();
    let mut next = async || -> std::io::Result<String> {
        lines.next_line().await?.ok_or(std::io::ErrorKind::UnexpectedEof.into())
    };
    // Offering nothing, so that every line comes whole.
    writer.write_all(&encode(&Hello { capabilities: Vec::new(), ..Hello::current() })).await?;
    let _: Hello = decode(&next().await?)?;
    let folder = folder.to_str().ok_or(std::io::Error::other("the home's path is not UTF-8"))?;
    let mut asked = 0;
    let mut asking = |message: ClientMessage| {
        asked += 1;
        encode(&ClientLine { id: RequestId(asked), message })
    };
    let start = request::Start {
        agent: Some(agent.to_owned()),
        selection: None,
        folder: folder.to_owned(),
        worktree: None,
        first: None,
        send_id: SendId::new().unwrap(),
    };
    writer.write_all(&asking(start.into())).await?;
    let DaemonLine::Reply(started) = decode(&next().await?)? else {
        return Err(std::io::Error::other("the daemon did not start the thread"));
    };
    started.read::<()>().map_err(|failure| std::io::Error::other(failure.message))?;
    let mut thread = match updated(&next().await?)? {
        ThreadUpdate::Snapshot { thread } => *thread,
        _ => return Err(std::io::Error::other("the thread's stream did not begin with the thread")),
    };
    let mut words = Words::new(7);
    for _ in 0..turns {
        let text = words.prose(40, 240);
        writer
            .write_all(&asking(ClientMessage::Send(request::Send {
                agent: None,
                steer: None,
                thread: thread.id,
                text,
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
            })))
            .await?;
        loop {
            let line = next().await?;
            if let DaemonLine::Reply(sent) = decode(&line)? {
                sent.read::<()>().map_err(|failure| std::io::Error::other(failure.message))?;
                continue;
            }
            let update = updated(&line)?;
            let ended = matches!(update, ThreadUpdate::Event { event: ThreadEvent::TurnCompleted { .. } });
            thread.take(update).map_err(|failure| std::io::Error::other(failure.message))?;
            if ended {
                break;
            }
        }
    }
    Ok(thread)
}

/// The update a line of the thread's stream carries.
fn updated(line: &str) -> std::io::Result<ThreadUpdate> {
    match decode(line)? {
        DaemonLine::Stream { line, .. } => match line.read::<ThreadUpdate, ()>() {
            Ok(Streamed::Item(update)) => Ok(update),
            Ok(Streamed::End(end)) => Err(std::io::Error::other(format!("the thread's stream ended: {end:?}"))),
            Err(failure) => Err(std::io::Error::other(failure.message)),
        },
        other => Err(std::io::Error::other(format!("the daemon sent {other:?} mid-turn"))),
    }
}

struct Working {
    turns: usize,
    words: Words,
    screenshots: [Vec<u8>; 3],
}

impl Default for Working {
    fn default() -> Self {
        let mut noise = Words::new(11);
        let screenshots = [220_000, 310_000, 480_000].map(|size| (0..size).map(|_| noise.next() as u8).collect());
        Self { turns: 0, words: Words::new(3), screenshots }
    }
}

impl Agent for Working {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            self.turns += 1;
            let reply = self.words.prose(1_500, 6_000);
            stream(turn, &reply).await;
            if self.turns.is_multiple_of(3) {
                let output = turn.start_item(ItemKind::AssistantText, "");
                turn.append(&output, "Ran the test suite.");
                let long = self.words.output(20_000, 60_000);
                turn.attach(&output, "text/plain", long.into_bytes()).await.expect("keep the output");
                turn.complete(output);
            }
            if self.turns.is_multiple_of(4) {
                let output = turn.start_item(ItemKind::AssistantText, "");
                turn.append(&output, "Checked the formatting.");
                let short = self.words.output(200, 600);
                turn.attach(&output, "text/plain", short.into_bytes()).await.expect("keep the output");
                turn.complete(output);
            }
            if self.turns.is_multiple_of(5) {
                let shot = turn.start_item(ItemKind::AssistantText, "");
                turn.append(&shot, "Took a screenshot.");
                let screenshot = self.screenshots[self.turns / 5 % 3].clone();
                turn.attach(&shot, "image/png", screenshot).await.expect("keep the screenshot");
                turn.complete(shot);
                stream(turn, &self.words.prose(400, 1_500)).await;
            }
            Ok(())
        })
    }
}

/// About 65 pieces a second, as a provider streams tokens.
async fn stream(turn: &mut Turn, text: &str) {
    let item = turn.start_item(ItemKind::AssistantText, "");
    for piece in text.split_inclusive([' ', '\n']) {
        tokio::time::sleep(Duration::from_millis(15)).await;
        turn.append(&item, piece);
    }
    turn.complete(item);
}

struct Words(u64);

const VOCABULARY: &[&str] = &[
    "the",
    "daemon",
    "thread",
    "file",
    "change",
    "is",
    "and",
    "to",
    "of",
    "a",
    "in",
    "that",
    "it",
    "test",
    "each",
    "`Store::open`",
    "`cargo test`",
    "returns",
    "error",
    "\"quoted\"",
    "line",
    "function",
    "so",
    "this",
    "with",
    "fn",
    "let",
    "mut",
    "self",
    "=>",
    "Ok(())",
    "{",
    "}",
    "write",
    "read",
    "append",
    "when",
    "which",
    "path",
];

impl Words {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn between(&mut self, low: usize, high: usize) -> usize {
        low + self.next() as usize % (high - low)
    }

    fn prose(&mut self, low: usize, high: usize) -> String {
        let length = self.between(low, high);
        let mut text = String::new();
        while text.len() < length {
            text.push_str(VOCABULARY[self.next() as usize % VOCABULARY.len()]);
            text.push_str(match self.next() % 40 {
                0 => ".\n\n",
                1..=3 => ". ",
                4 => ",\n",
                _ => " ",
            });
        }
        text
    }

    fn output(&mut self, low: usize, high: usize) -> String {
        let length = self.between(low, high);
        let mut text = String::new();
        while text.len() < length {
            let line = self.next() % 10_000;
            text.push_str(&format!("test store::case_{line} ... ok ({} ms)\n", self.next() % 300));
        }
        text
    }
}

#[cfg(target_os = "linux")]
mod counter {
    pub const DESCRIPTION: &str = "the kernel's count for this process, `write_bytes` in /proc/self/io: bytes it caused to be sent to storage, counted a page at a time as each page is dirtied";

    pub fn bytes_written() -> std::io::Result<u64> {
        let io = std::fs::read_to_string("/proc/self/io")?;
        io.lines()
            .find_map(|line| line.strip_prefix("write_bytes: "))
            .and_then(|count| count.trim().parse().ok())
            .ok_or_else(|| std::io::Error::other("/proc/self/io has no write_bytes"))
    }
}

#[cfg(target_os = "macos")]
mod counter {
    pub const DESCRIPTION: &str = "the kernel's count for this process, `ri_diskio_byteswritten` from proc_pid_rusage: bytes it caused to be written to disk";

    pub fn bytes_written() -> std::io::Result<u64> {
        let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
        // SAFETY: the flavour names `rusage_info_v2`, which the pointer has room for, and the call writes nothing else.
        let result = unsafe {
            libc::proc_pid_rusage(std::process::id() as i32, libc::RUSAGE_INFO_V2, usage.as_mut_ptr().cast())
        };
        if result != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the call succeeded, so it filled the structure.
        Ok(unsafe { usage.assume_init() }.ri_diskio_byteswritten)
    }
}

#[cfg(windows)]
mod counter {
    pub const DESCRIPTION: &str = "not counted on Windows";

    pub fn bytes_written() -> std::io::Result<u64> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}
