//! Commands that inspect the running daemon must never start it. The machines protocol still
//! supports selected requests across a thread protocol change.

use lithium_local::{LocalUser, Reader, Writer};
use lithium_protocol::machines::{MachinesAnswer, MachinesHello, MachinesRequest, StopOffer};
use lithium_protocol::{Hello, decode, encode};
use std::io;
use std::path::Path;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub(crate) struct LocalDaemon {
    pub(crate) reader: BufReader<Reader>,
    pub(crate) writer: Writer,
}

impl LocalDaemon {
    /// Only a failed connect can mean no daemon. A listener that closes before answering is a fault.
    pub(crate) async fn connect(socket: &Path) -> Result<Option<(Self, Hello, MachinesHello)>, String> {
        let stream = match lithium_local::connect(socket).await {
            Ok(stream) => stream,
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
                return Ok(None);
            }
            Err(error) => return Err(error.to_string()),
        };
        let peer = LocalUser::of_peer(&stream).map_err(|e| e.to_string())?;
        LocalUser::current().check_peer(&peer).map_err(|e| e.to_string())?;
        let (reader, mut writer) = lithium_local::split(stream);
        let mut reader = BufReader::new(reader);
        let threads = answer(&mut reader).await?;
        writer.write_all(&encode(&MachinesHello::current())).await.map_err(|e| e.to_string())?;
        let machines = answer(&mut reader).await?;
        Ok(Some((Self { reader, writer }, threads, machines)))
    }

    /// The daemon at `socket`, asked what its ending would end. `None` where nothing listens there.
    pub(crate) async fn stop_offer(socket: &Path) -> Result<Option<(Self, StopOffer)>, String> {
        let Some((mut daemon, _, machines)) = Self::connect(socket).await? else { return Ok(None) };
        if !machines.can_stop() {
            return Err("it is from before this command".to_owned());
        }
        match daemon.ask(MachinesRequest::Stop { offer: None }).await? {
            MachinesAnswer::Stop { offer } => Ok(Some((daemon, offer))),
            MachinesAnswer::Refused { reason } => Err(reason),
            _ => Err("it answered with what was not asked".to_owned()),
        }
    }

    pub(crate) async fn ask(&mut self, request: MachinesRequest) -> Result<MachinesAnswer, String> {
        self.writer.write_all(&encode(&request)).await.map_err(|e| e.to_string())?;
        answer(&mut self.reader).await
    }
}

async fn answer<T: serde::de::DeserializeOwned>(reader: &mut BufReader<Reader>) -> Result<T, String> {
    let mut line = String::new();
    reader.read_line(&mut line).await.map_err(|e| e.to_string())?;
    if !line.ends_with('\n') {
        return Err("it closed the connection before answering".into());
    }
    decode(&line).map_err(|error| format!("its reply was {error}"))
}
