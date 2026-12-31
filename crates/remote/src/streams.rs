//! Either end of a work link can start a conversation. Each direction of each stream has its own window of
//! unacknowledged blocks. The link reader never waits on a particular conversation or on the link writer.

use crate::noise;
use lithium_protocol::machines::{LINK_PAYLOAD, QUIET_FOR, SILENT_FOR};
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufWriter, DuplexStream};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

const BLOCK: usize = 16 * 1024;
const WINDOW: usize = 8;
const BETWEEN: usize = 64 * 1024;

#[derive(Clone)]
pub struct Streams(mpsc::Sender<oneshot::Sender<DuplexStream>>);

pub struct Driver {
    openings: mpsc::Receiver<oneshot::Sender<DuplexStream>>,
    // The dialer opens odd streams, its peer even ones. Neither reuses a number on this link.
    next: u64,
}

impl Streams {
    pub fn pair(dialer: bool) -> (Self, Driver) {
        let (open, openings) = mpsc::channel(16);
        (Self(open), Driver { openings, next: if dialer { 1 } else { 2 } })
    }

    pub async fn open(&self) -> io::Result<DuplexStream> {
        let (reply, stream) = oneshot::channel();
        self.0.send(reply).await.map_err(|_| io::ErrorKind::BrokenPipe)?;
        stream.await.map_err(|_| io::ErrorKind::BrokenPipe.into())
    }

    pub fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

impl Driver {
    /// Dropping this future or failing to hand off an incoming stream ends the whole link and all its streams.
    pub async fn run(
        mut self,
        wire: impl AsyncRead + AsyncWrite + Unpin,
        mut incoming: impl FnMut(DuplexStream) -> io::Result<()>,
    ) -> io::Result<()> {
        let (mut reader, writer) = tokio::io::split(wire);
        let (outgoing, mut frames) = mpsc::channel::<(u64, Frame)>(WINDOW);
        let sending = async {
            let mut writer = BufWriter::with_capacity(BLOCK + 10, writer);
            while let Some((id, frame)) = frames.recv().await {
                frame.write(id, &mut writer).await?;
            }
            Ok(())
        };
        let receiving = async {
            let mut active = HashMap::new();
            let mut tasks = JoinSet::new();
            let mut waiting = None;
            loop {
                // Keep the same read across local opens and closes, even in the middle of a frame.
                let reading = Frame::read(&mut reader);
                tokio::pin!(reading);
                let (id, frame) = loop {
                    tokio::select! {
                        received = &mut reading => match received? {
                            Some(frame) => break frame,
                            None => return Ok(()),
                        },
                        Some(reply) = self.openings.recv(), if waiting.is_none() => waiting = Some(reply),
                        // Reserve space for Open before starting a task, even when the link cannot drain.
                        Ok(slot) = outgoing.reserve(), if waiting.is_some() => {
                            let reply = waiting.take().expect("an open request is waiting");
                            if reply.is_closed() {
                                continue;
                            }
                            let id = self.next;
                            self.next += 2;
                            slot.send((id, Frame::Open));
                            let (route, stream) = Route::start(id, &outgoing, &mut tasks);
                            active.insert(id, route);
                            let _ = reply.send(stream);
                        }
                        Some(done) = tasks.join_next(), if !tasks.is_empty() => {
                            active.remove(&done?);
                        }
                    }
                };
                if matches!(frame, Frame::Open) {
                    if id % 2 == self.next % 2 || active.contains_key(&id) {
                        return Err(invalid());
                    }
                    let (route, stream) = Route::start(id, &outgoing, &mut tasks);
                    active.insert(id, route);
                    incoming(stream)?;
                } else if let Some(route) = active.get_mut(&id) {
                    // Replies already in flight when a stream closed can arrive after its task ended.
                    route.deliver(frame)?;
                }
            }
        };
        tokio::select! {
            result = sending => result,
            result = receiving => result,
        }
    }
}

/// Runs `driver` over a connection both ends have proven, until either breaks. Dropping this future ends the
/// connection and all its streams.
pub async fn carry(
    driver: Driver,
    secured: (TcpStream, snow::TransportState),
    incoming: impl FnMut(DuplexStream) -> io::Result<()>,
) -> io::Result<()> {
    carried(driver, secured, incoming, None).await
}

/// As [`carry`], at an end whose device sleeps: `heard` is told each time the other end is heard.
pub async fn carry_heard(
    driver: Driver,
    secured: (TcpStream, snow::TransportState),
    incoming: impl FnMut(DuplexStream) -> io::Result<()>,
    heard: &LastHeard,
) -> io::Result<()> {
    carried(driver, secured, incoming, Some(heard)).await
}

async fn carried(
    driver: Driver,
    (stream, transport): (TcpStream, snow::TransportState),
    incoming: impl FnMut(DuplexStream) -> io::Result<()>,
    heard: Option<&LastHeard>,
) -> io::Result<()> {
    let (network, local) = tokio::io::duplex(BETWEEN);
    tokio::select! {
        result = driver.run(local, incoming) => result,
        result = sealed(stream, transport, network, heard) => result,
    }
}

/// When an end of a connection last heard the other, by the clock on the wall. The timer that ends a silent connection
/// stands still while its device sleeps, as a phone does, and the clock on the wall goes on. So an end that sleeps
/// wakes holding a connection its timer has yet to end, which the other end gave up long before, and asks this.
#[derive(Clone)]
pub struct LastHeard {
    at: Arc<Mutex<SystemTime>>,
    now: fn() -> SystemTime,
}

impl LastHeard {
    /// Of a connection whose other end has just been heard. `now` reads the clock on the wall.
    pub fn new(now: fn() -> SystemTime) -> Self {
        Self { at: Arc::new(Mutex::new(now())), now }
    }

    fn again(&self) {
        *self.at.lock().unwrap_or_else(PoisonError::into_inner) = (self.now)();
    }

    /// Why the connection is lost, where it is: the rule its timer keeps, kept by the clock on the wall. A clock set
    /// back since the other end was heard counts as no silence, which leaves the connection to its timer. One set
    /// forward can call a connection lost that is not, which costs only making another.
    pub fn lost(&self) -> Option<io::Error> {
        let heard = *self.at.lock().unwrap_or_else(PoisonError::into_inner);
        let silent = (self.now)().duration_since(heard).unwrap_or_default();
        (silent > SILENT_FOR).then(|| unheard(silent))
    }
}

/// Once either direction fails, every user of the connection must reconnect. A quiet
/// connection still needs to notice a sleeping peer before the next request.
async fn sealed(
    stream: TcpStream,
    transport: snow::TransportState,
    wire: DuplexStream,
    heard: Option<&LastHeard>,
) -> io::Result<()> {
    let transport = Mutex::new(transport);
    let (mut from, mut to) = stream.into_split();
    let (mut reader, mut writer) = tokio::io::split(wire);
    let sending = async {
        let mut plain = vec![0; LINK_PAYLOAD];
        loop {
            let length = match tokio::time::timeout(QUIET_FOR, reader.read(&mut plain)).await {
                Ok(Ok(0)) => return Ok(()),
                Ok(n) => n?,
                Err(_) => 0,
            };
            let sealed = noise::seal(&mut transport.lock().unwrap_or_else(PoisonError::into_inner), &plain[..length])?;
            tokio::time::timeout(SILENT_FOR, noise::write_frame(&mut to, &sealed)).await.map_err(|_| unsent())??;
        }
    };
    let receiving = async {
        loop {
            let frame = tokio::time::timeout(SILENT_FOR, noise::read_frame(&mut from, usize::from(u16::MAX)))
                .await
                .map_err(|_| unheard(SILENT_FOR))??;
            let plain = noise::open(&mut transport.lock().unwrap_or_else(PoisonError::into_inner), &frame)?;
            if let Some(heard) = heard {
                heard.again();
            }
            writer.write_all(&plain).await?;
        }
    };
    tokio::select! {
        result = sending => result,
        result = receiving => result,
    }
}

/// Why a connection that went quiet was ended, for whoever says so to its user.
fn unheard(silent: Duration) -> io::Error {
    let said = format!("Nothing was heard on it for {} seconds", silent.as_secs());
    io::Error::new(io::ErrorKind::TimedOut, said)
}

fn unsent() -> io::Error {
    let said = format!("Nothing could be sent on it for {} seconds", SILENT_FOR.as_secs());
    io::Error::new(io::ErrorKind::TimedOut, said)
}

enum Frame {
    Open,
    Data(Vec<u8>),
    /// One more block fits in the receiver's window.
    Credit,
    /// No more data follows in this direction. The other side may still reply.
    Finish,
    /// The reader is gone. Stop sending data in the opposite direction.
    Stop,
}

// A stream number followed by a block length. Lengths outside 1..=BLOCK carry control messages.
const OPEN: u16 = 0;
const CREDIT: u16 = 0xfffd;
const FINISH: u16 = 0xfffe;
const STOP: u16 = 0xffff;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid work stream frame")
}

impl Frame {
    async fn read(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<(u64, Self)>> {
        let mut id = [0; 8];
        let read = reader.read(&mut id).await?;
        if read == 0 {
            return Ok(None);
        }
        reader.read_exact(&mut id[read..]).await?;
        let frame = match reader.read_u16().await? {
            OPEN => Self::Open,
            CREDIT => Self::Credit,
            FINISH => Self::Finish,
            STOP => Self::Stop,
            length if usize::from(length) <= BLOCK => {
                let mut data = vec![0; usize::from(length)];
                reader.read_exact(&mut data).await?;
                Self::Data(data)
            }
            _ => return Err(invalid()),
        };
        Ok(Some((u64::from_be_bytes(id), frame)))
    }

    async fn write(self, id: u64, writer: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
        writer.write_u64(id).await?;
        let length = match &self {
            Self::Open => OPEN,
            Self::Credit => CREDIT,
            Self::Finish => FINISH,
            Self::Stop => STOP,
            Self::Data(data) => data.len() as u16,
        };
        writer.write_u16(length).await?;
        if let Self::Data(data) = self {
            writer.write_all(&data).await?;
        }
        writer.flush().await
    }
}

struct Route {
    blocks: Option<mpsc::Sender<Vec<u8>>>,
    credits: Option<mpsc::Sender<()>>,
}

impl Route {
    fn start(id: u64, outgoing: &mpsc::Sender<(u64, Frame)>, tasks: &mut JoinSet<u64>) -> (Self, DuplexStream) {
        // Nothing can overtake what waits here, so it holds only one block.
        let (local, stream) = tokio::io::duplex(BLOCK);
        let (blocks, receive) = mpsc::channel(WINDOW);
        let (credits, replenish) = mpsc::channel(WINDOW);
        let outgoing = outgoing.clone();
        tasks.spawn(async move {
            relay(id, local, receive, replenish, outgoing).await;
            id
        });
        (Self { blocks: Some(blocks), credits: Some(credits) }, stream)
    }

    fn deliver(&mut self, frame: Frame) -> io::Result<()> {
        // A closed half may still have blocks or credits in flight. A full queue exceeds the agreed window.
        fn offer<T>(queue: &Option<mpsc::Sender<T>>, item: T) -> io::Result<()> {
            if let Some(queue) = queue
                && let Err(mpsc::error::TrySendError::Full(_)) = queue.try_send(item)
            {
                return Err(invalid());
            }
            Ok(())
        }
        match frame {
            Frame::Open => return Err(invalid()),
            Frame::Data(data) => offer(&self.blocks, data)?,
            Frame::Credit => offer(&self.credits, ())?,
            Frame::Finish => self.blocks = None,
            Frame::Stop => self.credits = None,
        }
        Ok(())
    }
}

async fn relay(
    id: u64,
    stream: DuplexStream,
    mut blocks: mpsc::Receiver<Vec<u8>>,
    mut credits: mpsc::Receiver<()>,
    outgoing: mpsc::Sender<(u64, Frame)>,
) {
    let (mut reader, mut writer) = tokio::io::split(stream);
    let mut buffer = vec![0; BLOCK];
    let mut current;
    let mut pending: &[u8] = &[];
    let mut window = WINDOW;
    let mut sending = true;
    let mut receiving = true;
    while sending || receiving {
        let frame = tokio::select! {
            credit = credits.recv(), if sending => {
                if credit.is_some() {
                    window += 1;
                } else {
                    sending = false;
                }
                continue;
            }
            read = reader.read(&mut buffer), if sending && window > 0 => {
                let Ok(read) = read else { return };
                if read == 0 {
                    sending = false;
                    // A dropped DuplexStream has also closed its reader. A write shutdown alone still allows a reply.
                    if receiving && writer.write(&[]).await.is_err() {
                        receiving = false;
                        if outgoing.send((id, Frame::Stop)).await.is_err() {
                            return;
                        }
                    }
                    Frame::Finish
                } else {
                    window -= 1;
                    Frame::Data(buffer[..read].to_vec())
                }
            }
            block = blocks.recv(), if receiving && pending.is_empty() => {
                if let Some(block) = block {
                    current = block;
                    pending = &current;
                } else {
                    receiving = false;
                    let _ = writer.shutdown().await;
                }
                continue;
            }
            result = writer.write_buf(&mut pending), if receiving && !pending.is_empty() => {
                if result.is_ok() {
                    if !pending.is_empty() {
                        continue;
                    }
                    Frame::Credit
                } else {
                    receiving = false;
                    Frame::Stop
                }
            }
        };
        if outgoing.send((id, frame)).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn simultaneous_callers_receive_their_own_complete_replies() {
        let (left, right) = tokio::io::duplex(4096);
        let (a, dialer) = Streams::pair(true);
        let (b, peer) = Streams::pair(false);
        let (to_a, mut at_a) = mpsc::unbounded_channel();
        let (to_b, mut at_b) = mpsc::unbounded_channel();

        async fn exchange(mut caller: DuplexStream, mut server: DuplexStream, request: &[u8], reply: &[u8]) {
            caller.write_all(request).await.unwrap();
            caller.shutdown().await.unwrap();
            let mut received = Vec::new();
            server.read_to_end(&mut received).await.unwrap();
            assert_eq!(received, request);
            let answer = async move { server.write_all(reply).await.unwrap() };
            let mut response = Vec::new();
            let ((), read) = tokio::join!(answer, caller.read_to_end(&mut response));
            assert_eq!(read.unwrap(), reply.len());
            assert!(response == reply);
        }

        let left = dialer.run(left, |stream| to_a.send(stream).map_err(io::Error::other));
        let right = peer.run(right, |stream| to_b.send(stream).map_err(io::Error::other));
        tokio::select! {
            result = left => panic!("dialer ended: {result:?}"),
            result = right => panic!("peer ended: {result:?}"),
            _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("streams stalled"),
            () = async {
                let (a, b) = tokio::try_join!(a.open(), b.open()).unwrap();
                let server_a = at_a.recv().await.unwrap();
                let server_b = at_b.recv().await.unwrap();
                let history = b"conversation".repeat(32_000);
                tokio::join!(
                    exchange(a, server_b, b"history", &history),
                    exchange(b, server_a, b"status", b"done"),
                );
            } => {}
        }
    }
}
