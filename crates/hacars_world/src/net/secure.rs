//! The encryption between a server and its clients.
//!
//! It's the Noise protocol (`Noise_NX_25519_ChaChaPoly_BLAKE2s`), by the `snow` library.
//! Every connection has keys of its own, made in two messages that also prove which server
//! it is. After that, everything travels in sealed records: two bytes of length, then up to
//! 64 KiB. One that was changed, left out, repeated or put elsewhere can't be opened, and
//! that ends the connection.
//!
//! Encryption alone doesn't help against somebody in between who answers in the server's
//! place. So in an event, the codes end with the server's [`fingerprint`], and a client
//! sends nothing to a server that has another one.

use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use snow::{Builder, HandshakeState, StatelessTransportState};

use super::{MAGIC, VERSION, bad};

const PATTERN: &str = "Noise_NX_25519_ChaChaPoly_BLAKE2s";
/// Noise's limit for a message, and what sealing adds to it.
const MAX_RECORD: usize = 65_535;
const SEAL: usize = 16;

/// Nothing in a code looks like something else in it.
pub(crate) const CODE_LETTERS: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
/// Five bits a letter, so 80 in all. It would take 2^80 tries to make a key that has the same.
pub(crate) const FINGERPRINT_LETTERS: usize = 16;

fn broken(e: snow::Error) -> io::Error {
    bad(format!("the encryption failed: {e}"))
}

/// What a server proves with that it's itself.
#[derive(Clone, Serialize, Deserialize)]
pub struct Keys {
    private: Vec<u8>,
    public: Vec<u8>,
}

impl Keys {
    pub fn generate() -> Self {
        let pair = builder().generate_keypair().expect("the system has random numbers");
        Self { private: pair.private, public: pair.public }
    }

    /// What people can compare: the beginning of the public key.
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.public)
    }

    #[cfg(test)]
    pub(crate) fn private(&self) -> &[u8] {
        &self.private
    }
}

pub(super) fn fingerprint(public: &[u8]) -> String {
    let bit = |i: usize| public.get(i / 8).is_some_and(|byte| byte >> (7 - i % 8) & 1 == 1);
    let letter = |n: usize| (0..5).fold(0, |value, i| value << 1 | usize::from(bit(n * 5 + i)));
    (0..FINGERPRINT_LETTERS).map(|n| char::from(CODE_LETTERS[letter(n)])).collect()
}

fn builder<'a>() -> Builder<'a> {
    Builder::new(PATTERN.parse().expect("a pattern that snow knows"))
}

/// Both sides must have greeted each other with the same version, or the keys won't match.
fn prologue() -> Vec<u8> {
    [&MAGIC[..], &VERSION.to_le_bytes()].concat()
}

/// A server's side of the beginning.
pub(super) fn accept(stream: &TcpStream, keys: &Keys) -> io::Result<(Sender, Receiver)> {
    let prologue = prologue();
    let mut noise = builder().prologue(&prologue).local_private_key(&keys.private).build_responder().map_err(broken)?;
    hear(stream, &mut noise)?;
    say(stream, &mut noise)?;
    channel(stream, noise)
}

/// A client's side. Returns the server's public key too, which has been proven by now.
pub(super) fn connect(stream: &TcpStream) -> io::Result<(Sender, Receiver, Vec<u8>)> {
    let prologue = prologue();
    let mut noise = builder().prologue(&prologue).build_initiator().map_err(broken)?;
    say(stream, &mut noise)?;
    hear(stream, &mut noise)?;
    let key = noise.get_remote_static().ok_or_else(|| bad("the server has no key".into()))?.to_vec();
    let (sender, receiver) = channel(stream, noise)?;
    Ok((sender, receiver, key))
}

fn say(mut stream: &TcpStream, noise: &mut HandshakeState) -> io::Result<()> {
    let mut message = [0; 256];
    let n = noise.write_message(&[], &mut message).map_err(broken)?;
    stream.write_all(&[&(n as u16).to_le_bytes()[..], &message[..n]].concat())
}

fn hear(mut stream: &TcpStream, noise: &mut HandshakeState) -> io::Result<()> {
    let mut len = [0; 2];
    stream.read_exact(&mut len)?;
    let mut message = [0; 256];
    let message = message.get_mut(..u16::from_le_bytes(len).into()).ok_or_else(|| bad("too long a hello".into()))?;
    stream.read_exact(message)?;
    noise.read_message(message, &mut [0; 256]).map_err(broken)?;
    Ok(())
}

fn channel(stream: &TcpStream, noise: HandshakeState) -> io::Result<(Sender, Receiver)> {
    let noise = Arc::new(noise.into_stateless_transport_mode().map_err(broken)?);
    let sender = Sender { noise: Arc::clone(&noise), sent: 0, stream: stream.try_clone()? };
    let stream = BufReader::new(stream.try_clone()?);
    Ok((sender, Receiver { noise, received: 0, stream, sealed: Vec::new(), open: Vec::new(), taken: 0 }))
}

/// Seals whatever is written to it.
pub(super) struct Sender {
    noise: Arc<StatelessTransportState>,
    /// Numbers the records. The same number is never used twice.
    sent: u64,
    stream: TcpStream,
}

impl Sender {
    /// Ends the connection, in both directions.
    pub fn shutdown(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl Write for Sender {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let bytes = &bytes[..bytes.len().min(MAX_RECORD - SEAL)];
        if bytes.is_empty() {
            return Ok(0);
        }
        let mut record = vec![0; 2 + bytes.len() + SEAL];
        let n = self.noise.write_message(self.sent, bytes, &mut record[2..]).map_err(broken)?;
        self.sent += 1;
        record[..2].copy_from_slice(&(n as u16).to_le_bytes());
        self.stream.write_all(&record[..2 + n])?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// Opens what a [`Sender`] has sealed.
pub(super) struct Receiver {
    noise: Arc<StatelessTransportState>,
    received: u64,
    stream: BufReader<TcpStream>,
    sealed: Vec<u8>,
    /// The last record, and how much of it has been read.
    open: Vec<u8>,
    taken: usize,
}

impl Receiver {
    /// Gets the next record. `false` if the connection ended before it.
    fn next(&mut self) -> io::Result<bool> {
        let mut len = [0; 2];
        if self.stream.read(&mut len[..1])? == 0 {
            return Ok(false);
        }
        self.stream.read_exact(&mut len[1..])?;
        self.sealed.resize(u16::from_le_bytes(len).into(), 0);
        self.stream.read_exact(&mut self.sealed)?;
        self.open.resize(self.sealed.len(), 0);
        let n = self.noise.read_message(self.received, &self.sealed, &mut self.open).map_err(broken)?;
        self.received += 1;
        self.open.truncate(n);
        self.taken = 0;
        Ok(true)
    }
}

impl Read for Receiver {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.taken == self.open.len() {
            if !self.next()? {
                return Ok(0);
            }
        }
        let n = (&self.open[self.taken..]).read(out)?;
        self.taken += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Two ends of a connection on this computer.
    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        (a, listener.accept().unwrap().0)
    }

    /// Somebody in between, who can do what they like to each record to the server.
    fn through(meddle: impl Fn(Vec<Vec<u8>>) -> Vec<Vec<u8>>) -> (Vec<u8>, io::Result<Vec<u8>>) {
        let keys = Keys::generate();
        let (client, mut outside) = pair();
        let (mut inside, server) = pair();
        let record = |from: &mut TcpStream| {
            let mut len = [0; 2];
            from.read_exact(&mut len).unwrap();
            let mut all = len.to_vec();
            all.resize(2 + usize::from(u16::from_le_bytes(len)), 0);
            from.read_exact(&mut all[2..]).unwrap();
            all
        };
        std::thread::scope(|s| {
            let server = s.spawn(|| accept(&server, &keys).unwrap());
            let client = s.spawn(|| connect(&client).unwrap());
            inside.write_all(&record(&mut outside)).unwrap();
            outside.write_all(&record(&mut inside)).unwrap();
            let (_, mut receiver) = server.join().unwrap();
            let (mut sender, _, key) = client.join().unwrap();
            assert_eq!(fingerprint(&key), keys.fingerprint());
            for text in ["the code ", "is SESAME", ", tell nobody"] {
                sender.write_all(text.as_bytes()).unwrap();
            }
            let records: Vec<Vec<u8>> = (0..3).map(|_| record(&mut outside)).collect();
            let seen = records.concat();
            inside.write_all(&meddle(records).concat()).unwrap();
            inside.shutdown(Shutdown::Write).unwrap();
            let mut got = Vec::new();
            (seen, receiver.read_to_end(&mut got).map(|_| got))
        })
    }

    #[test]
    fn nobody_in_between_can_read_or_change_anything() {
        let (seen, got) = through(|records| records);
        assert_eq!(got.unwrap(), b"the code is SESAME, tell nobody");
        assert!(!seen.windows(6).any(|w| w == b"SESAME"));
        let changed = |mut records: Vec<Vec<u8>>| {
            records[1][5] ^= 1;
            records
        };
        assert!(through(changed).1.is_err());
        assert!(through(|r| vec![r[0].clone(), r[0].clone()]).1.is_err(), "sent twice");
        assert!(through(|r| vec![r[0].clone(), r[2].clone()]).1.is_err(), "left out");
        assert!(through(|r| vec![r[1].clone(), r[0].clone()]).1.is_err(), "out of order");
        assert!(through(|r| vec![r[0].clone(), r[1][..9].to_vec()]).1.is_err(), "cut short");
    }

    #[test]
    fn long_messages_take_several_records() {
        let keys = Keys::generate();
        let (client, server) = pair();
        let long: Vec<u8> = (0..300_000u32).map(|i| ((i * 7) >> 3) as u8).collect();
        std::thread::scope(|s| {
            let sent = s.spawn(|| {
                let (mut sender, ..) = connect(&client).unwrap();
                sender.write_all(&long).unwrap();
                sender.shutdown();
            });
            let (_, mut receiver) = accept(&server, &keys).unwrap();
            let mut got = Vec::new();
            receiver.read_to_end(&mut got).unwrap();
            assert!(got == long);
            sent.join().unwrap();
        });
    }

    #[test]
    fn fingerprints() {
        assert_eq!(fingerprint(&[0; 32]), "AAAAAAAAAAAAAAAA");
        assert_eq!(fingerprint(&[0xFF; 32]), "9999999999999999");
        assert_eq!(&fingerprint(&[0b0000_1000, 0b1000_0000, 0, 0, 0, 0, 0, 0, 0, 1])[..3], "BCA");
        assert_ne!(Keys::generate().fingerprint(), Keys::generate().fingerprint());
    }
}
