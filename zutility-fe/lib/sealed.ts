import {
  Aes256Gcm,
  CipherSuite,
  DhkemX25519HkdfSha256,
  HkdfSha256,
} from '@hpke/core'

export const AAD_DOMAIN = 'zu-hpke-v1'

export interface AadInput {
  intentId: string
  nonceHex: string
  userId: string
  productId: string
  utilitySlug: string
  countryIso2: string
  variationCode?: string | null
  meterType?: string | null
  amountMinor: number
  currency: string
  kid: string
  intentCreatedAt: number
}

export interface SealedPayload {
  service_ref: string
  inputs: Record<string, string>
}

const suite = new CipherSuite({
  kem: new DhkemX25519HkdfSha256(),
  kdf: new HkdfSha256(),
  aead: new Aes256Gcm(),
})

export function encodeFields(fields: string[]): Uint8Array {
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

export function buildAad(input: AadInput): Uint8Array {
  return encodeFields([
    AAD_DOMAIN,
    input.intentId,
    input.nonceHex,
    input.userId,
    input.productId,
    input.utilitySlug,
    input.countryIso2,
    input.variationCode ?? '',
    input.meterType ?? '',
    String(input.amountMinor),
    input.currency,
    input.kid,
    String(input.intentCreatedAt),
  ])
}

export function toBase64(bytes: Uint8Array): string {
  let binary = ''
  for (const byte of bytes) {
    binary += String.fromCharCode(byte)
  }
  return btoa(binary)
}

export function fromBase64(value: string): Uint8Array {
  const binary = atob(value)
  const bytes = new Uint8Array(binary.length)
  for (let index = 0; index < binary.length; index++) {
    bytes[index] = binary.charCodeAt(index)
  }
  return bytes
}

export function amountToMinor(amount: string, currency: string): number {
  const exponent = currency.toUpperCase() === 'XOF' ? 0 : 2
  const value = Number(amount)
  if (!Number.isFinite(value) || value <= 0) {
    throw new Error('Enter an amount')
  }
  return Math.round(value * 10 ** exponent)
}

export async function sealPayload(
  publicKeyBase64: string,
  aad: Uint8Array,
  payload: SealedPayload
): Promise<{ enc: string; ciphertext: string }> {
  const recipientPublicKey = await suite.kem.deserializePublicKey(
    fromBase64(publicKeyBase64)
  )
  const context = await suite.createSenderContext({
    recipientPublicKey,
    info: new Uint8Array(),
  })
  const plaintext = new TextEncoder().encode(JSON.stringify(payload))
  const ciphertext = await context.seal(plaintext, aad)
  return {
    enc: toBase64(new Uint8Array(context.enc)),
    ciphertext: toBase64(new Uint8Array(ciphertext)),
  }
}
