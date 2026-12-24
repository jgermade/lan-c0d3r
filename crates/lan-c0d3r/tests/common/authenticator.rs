// A passkey in software, for tests: ES256, no attestation.

use rcgen::{KeyPair, PKCS_ECDSA_P256_SHA256, PublicKeyData, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// A user who was there and proved who they are.
pub const VERIFIED: u8 = 0x05;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64url without padding, as WebAuthn's JSON has it.
pub fn b64(bytes: &[u8]) -> String {
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let mut group = [0; 4];
        group[1..=chunk.len()].copy_from_slice(chunk);
        let group = u32::from_be_bytes(group);
        for index in 0..=chunk.len() {
            let six = (group >> (18 - 6 * index)) & 63;
            text.push(char::from(ALPHABET[six as usize]));
        }
    }
    text
}

fn unb64(value: &Value) -> Vec<u8> {
    let (mut bytes, mut bits, mut held) = (Vec::new(), 0u32, 0);
    for byte in value.as_str().unwrap().bytes() {
        let six = ALPHABET.iter().position(|&c| c == byte).unwrap();
        bits = (bits << 6) | six as u32;
        held += 6;
        if held >= 8 {
            held -= 8;
            bytes.push((bits >> held) as u8);
        }
    }
    bytes
}

pub struct Authenticator {
    key: KeyPair,
    id: [u8; 16],
    user: Vec<u8>,
    rp: String,
    uses: u32,
    /// Found without its id, as signing in needs.
    discoverable: bool,
}

impl Authenticator {
    pub fn new() -> Self {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let id = Sha256::digest(key.der_bytes())[..16].try_into().unwrap();
        Self {
            key,
            id,
            user: Vec::new(),
            rp: String::new(),
            uses: 0,
            discoverable: false,
        }
    }

    /// `flags`: 0x01 present, 0x04 verified, 0x40 a new credential follows.
    fn data(&self, flags: u8, credential: &[u8]) -> Vec<u8> {
        let mut data = Sha256::digest(self.rp.as_bytes()).to_vec();
        data.push(flags);
        data.extend(self.uses.to_be_bytes());
        data.extend(credential);
        data
    }

    fn response(&self, response: Value) -> Value {
        json!({ "id": b64(&self.id), "rawId": b64(&self.id), "type": "public-key",
                "response": response, "extensions": {} })
    }

    pub fn create(&mut self, options: &impl serde::Serialize, origin: &str) -> Value {
        let options = &serde_json::to_value(options).unwrap()["publicKey"];
        self.rp = options["rp"]["id"].as_str().unwrap().into();
        self.user = unb64(&options["user"]["id"]);
        self.discoverable = options["authenticatorSelection"]["residentKey"] == "required";

        // AAGUID, the id's length, the id and the COSE key.
        let mut credential = vec![0; 16];
        credential.extend((self.id.len() as u16).to_be_bytes());
        credential.extend(self.id);
        let point = self.key.der_bytes();
        assert_eq!((point.len(), point[0]), (65, 4), "an uncompressed point");
        credential.extend([0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 32]);
        credential.extend(&point[1..33]);
        credential.extend([0x22, 0x58, 32]);
        credential.extend(&point[33..]);

        // CBOR: {"fmt": "none", "attStmt": {}, "authData": bytes}.
        let data = self.data(0x45, &credential);
        let mut attestation = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x58".to_vec();
        attestation.push(u8::try_from(data.len()).unwrap());
        attestation.extend(data);
        let client = json!({ "type": "webauthn.create", "challenge": options["challenge"],
                             "origin": origin, "crossOrigin": false });
        self.response(json!({
            "clientDataJSON": b64(client.to_string().as_bytes()),
            "attestationObject": b64(&attestation),
        }))
    }

    pub fn get(&mut self, options: &impl serde::Serialize, origin: &str, flags: u8) -> Value {
        let options = &serde_json::to_value(options).unwrap()["publicKey"];
        let named = options["allowCredentials"]
            .as_array()
            .is_some_and(|named| !named.is_empty());
        assert!(named || self.discoverable, "no passkey is found here");
        self.uses += 1;
        let client = json!({ "type": "webauthn.get", "challenge": options["challenge"],
                             "origin": origin, "crossOrigin": false })
        .to_string();
        let data = self.data(flags, &[]);
        let mut signed = data.clone();
        signed.extend(Sha256::digest(client.as_bytes()));
        self.response(json!({
            "clientDataJSON": b64(client.as_bytes()),
            "authenticatorData": b64(&data),
            "signature": b64(&self.key.sign(&signed).unwrap()),
            "userHandle": b64(&self.user),
        }))
    }
}

impl Authenticator {
    /// Claims to be `other`, without its private key.
    #[allow(dead_code)]
    pub fn impersonate(&mut self, other: &Authenticator) {
        self.id = other.id;
        self.user.clone_from(&other.user);
        self.rp.clone_from(&other.rp);
        self.discoverable = other.discoverable;
    }
}
