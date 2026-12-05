import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'
import { createHash } from 'node:crypto'
import {
  Aes256Gcm,
  CipherSuite,
  DhkemX25519HkdfSha256,
  HkdfSha256,
} from '@hpke/core'

const here = dirname(fileURLToPath(import.meta.url))
const vectorPath = resolve(here, '../../shared/sealed-dispatch-vectors.json')
const AAD_DOMAIN = 'zu-hpke-v1'
const ATTEST_DOMAIN = 'zu-attest-v1'

function encodeFields(fields) {
  const encoder = new TextEncoder()
  const encoded = fields.map((field) => encoder.encode(field))
  const total = encoded.reduce((sum, bytes) => sum + 2 + bytes.length, 0)
  const out = new Uint8Array(total)
  const view = new DataView(out.buffer)
  let offset = 0
  for (const bytes of encoded) {
    view.setUint16(offset, bytes.length)
    offset += 2
    out.set(bytes, offset)
    offset += bytes.length
  }
  return out
}

function hex(bytes) {
  return Buffer.from(bytes).toString('hex')
}

function fromHex(value) {
  return new Uint8Array(Buffer.from(value, 'hex'))
}

function toBase64(bytes) {
  return Buffer.from(bytes).toString('base64')
}

function fromBase64(value) {
  return new Uint8Array(Buffer.from(value, 'base64'))
}

function sha256Hex(bytes) {
  return createHash('sha256').update(bytes).digest('hex')
}

function readStdin() {
  return new Promise((resolvePromise) => {
    let data = ''
    process.stdin.setEncoding('utf8')
    process.stdin.on('data', (chunk) => {
      data += chunk
    })
    process.stdin.on('end', () => resolvePromise(data))
  })
}

function assertEqual(label, actual, expected) {
  if (actual !== expected) {
    console.error(`${label} mismatch\nactual:   ${actual}\nexpected: ${expected}`)
    process.exit(1)
  }
}

function checkVector() {
  const vector = JSON.parse(readFileSync(vectorPath, 'utf8'))
  const aad = vector.aad
  const aadHex = hex(
    encodeFields([
      AAD_DOMAIN,
      aad.intent_id,
      aad.nonce_hex,
      aad.user_id,
      aad.product_id,
      aad.utility_slug,
      aad.country_iso2,
      aad.variation_code ?? '',
      aad.meter_type ?? '',
      String(aad.amount_minor),
      aad.currency,
      aad.kid,
      String(aad.intent_created_at),
    ])
  )
  assertEqual('aad', aadHex, vector.aad_hex)

  const attestation = vector.attestation
  const ciphertext = fromHex(attestation.ciphertext_hex)
  const preimageHex = hex(
    encodeFields([
      ATTEST_DOMAIN,
      attestation.intent_id,
      attestation.kid,
      sha256Hex(ciphertext),
      attestation.valid ? '1' : '0',
      attestation.masked_ref,
      sha256Hex(new TextEncoder().encode(attestation.masked_name)),
      String(attestation.expires_at),
    ])
  )
  assertEqual('attestation', preimageHex, vector.attestation_hex)
  console.log('sealed dispatch vectors match')
}

async function suiteContext() {
  return new CipherSuite({
    kem: new DhkemX25519HkdfSha256(),
    kdf: new HkdfSha256(),
    aead: new Aes256Gcm(),
  })
}


async function selftest() {
  const suite = await suiteContext()
  const keyPair = await suite.kem.generateKeyPair()
  const aad = new TextEncoder().encode('zu-hpke-v1|selftest')
  const plaintext = JSON.stringify({
    service_ref: '08012345678',
    inputs: {},
  })
  const sender = await suite.createSenderContext({
    recipientPublicKey: keyPair.publicKey,
  })
  const ciphertext = await sender.seal(
    new TextEncoder().encode(plaintext),
    aad
  )
  const recipient = await suite.createRecipientContext({
    recipientKey: keyPair.privateKey,
    enc: sender.enc,
  })
  const opened = await recipient.open(ciphertext, aad)
  const decoded = new TextDecoder().decode(opened)
  if (decoded !== plaintext) {
    throw new Error('selftest plaintext mismatch')
  }
  console.log('sealed dispatch selftest ok')
}

async function seal(request) {
  const suite = await suiteContext()
  const recipientPublicKey = await suite.kem.deserializePublicKey(
    fromBase64(request.public_key)
  )
  const context = await suite.createSenderContext({
    recipientPublicKey,
    info: new Uint8Array(),
  })
  const ciphertext = await context.seal(
    new TextEncoder().encode(request.plaintext),
    fromBase64(request.aad)
  )
  return {
    enc: toBase64(new Uint8Array(context.enc)),
    ciphertext: toBase64(new Uint8Array(ciphertext)),
  }
}

async function open(request) {
  const suite = await suiteContext()
  const recipientKey = await suite.kem.deserializePrivateKey(
    fromBase64(request.private_key)
  )
  const context = await suite.createRecipientContext({
    recipientKey,
    enc: fromBase64(request.enc),
    info: new Uint8Array(),
  })
  const plaintext = await context.open(fromBase64(request.ciphertext), fromBase64(request.aad))
  return { plaintext: new TextDecoder().decode(plaintext) }
}

const mode = process.argv[2]
if (mode === 'vector') {
  checkVector()
} else if (mode === 'selftest') {
  await selftest()
} else if (mode === 'seal' || mode === 'open') {
  const input = JSON.parse(await readStdin())
  const output = mode === 'seal' ? await seal(input) : await open(input)
  process.stdout.write(JSON.stringify(output))
} else {
  console.error('usage: sealed-interop.mjs vector|selftest|seal|open')
  process.exit(2)
}
