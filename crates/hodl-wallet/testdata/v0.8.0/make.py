"""Write `w.vault` and `btc-scan.bin` beside this file: a vault and a Bitcoin scan
cache in the formats of hodl 0.8.0 (`src/vault.rs` and `src/cache.rs`), made
apart from hodl. The seed, the password, the salt and the nonces are made up.

Needs the `cryptography` package.
"""

import hashlib
import struct
from pathlib import Path

from cryptography.hazmat.primitives.ciphers.aead import ChaCha20Poly1305
from cryptography.hazmat.primitives.kdf.argon2 import Argon2id

PASSWORD = b"not a real password"
SEED = bytes(range(64))
SALT = bytes(range(16))
VAULT_NONCE = bytes([0x11]) * 12
CACHE_NONCE = bytes([0x22]) * 12
# The costs hodl makes a vault with: KiB of memory, passes and lanes.
M_COST, T_COST, LANES = 64 * 1024, 3, 1

# A `WalletScan` as hodl stores it.
SCAN = """\
highest_index_receive = 1
highest_index_change = 0

[[used]]
account = 0
index = 0
change = 0
address = "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu"

[used.balance]
confirmed = 12345
pending = 678

[total]
confirmed = 12345
pending = 678
"""


def vault():
    params = struct.pack("<IIII", M_COST, T_COST, LANES, 0)
    header = b"HODLVLT\0" + struct.pack(">H", 1) + params + SALT + VAULT_NONCE
    kdf = Argon2id(
        salt=SALT, length=32, iterations=T_COST, lanes=LANES, memory_cost=M_COST
    )
    plaintext = bytes([len(SEED)]) + SEED
    cipher = ChaCha20Poly1305(kdf.derive(PASSWORD))
    return header + cipher.encrypt(VAULT_NONCE, plaintext, header)


def cache():
    header = b"HCAC" + struct.pack(">H", 1)
    key = hashlib.sha256(b"hodl-cache-v1\0" + SEED).digest()
    sealed = ChaCha20Poly1305(key).encrypt(CACHE_NONCE, SCAN.encode(), header)
    return header + CACHE_NONCE + sealed


here = Path(__file__).resolve().parent
(here / "w.vault").write_bytes(vault())
(here / "btc-scan.bin").write_bytes(cache())
