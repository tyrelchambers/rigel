// Just enough DER reading to show what a TLS Secret holds: when the first
// certificate in tls.crt expires, the hosts it covers and who issued it.
// No signature checks; this is for display only.

export interface CertInfo {
  notAfter: Date;
  dnsNames: string[];
  commonName?: string;
  issuer?: string;
}

interface Tlv {
  tag: number;
  start: number;
  end: number;
}

function tlv(b: Uint8Array, i: number): Tlv {
  const tag = b[i];
  let len = b[i + 1];
  let p = i + 2;
  if (len & 0x80) {
    const n = len & 0x7f;
    len = 0;
    for (let k = 0; k < n; k++) len = len * 256 + b[p++];
  }
  if (p + len > b.length) throw new Error("truncated");
  return { tag, start: p, end: p + len };
}

function kids(b: Uint8Array, t: Tlv): Tlv[] {
  const out: Tlv[] = [];
  for (let i = t.start; i < t.end; ) {
    const c = tlv(b, i);
    out.push(c);
    i = c.end;
  }
  return out;
}

const text = (b: Uint8Array, t: Tlv) => new TextDecoder().decode(b.subarray(t.start, t.end));
const sameBytes = (b: Uint8Array, t: Tlv, oid: number[]) => t.end - t.start === oid.length && oid.every((v, i) => b[t.start + i] === v);

const OID_CN = [0x55, 0x04, 0x03];
const OID_O = [0x55, 0x04, 0x0a];
const OID_SAN = [0x55, 0x1d, 0x11];

function nameAttr(b: Uint8Array, name: Tlv, oid: number[]): string | undefined {
  for (const set of kids(b, name)) {
    for (const pair of kids(b, set)) {
      const [id, value] = kids(b, pair);
      if (id && value && sameBytes(b, id, oid)) return text(b, value);
    }
  }
  return undefined;
}

function time(b: Uint8Array, t: Tlv): Date {
  const s = text(b, t);
  const full = t.tag === 0x17 ? `${Number(s.slice(0, 2)) < 50 ? "20" : "19"}${s}` : s;
  const [y, mo, d, h, mi, se] = [0, 4, 6, 8, 10, 12].map((i, k) => Number(full.slice(i, i + (k === 0 ? 4 : 2))));
  return new Date(Date.UTC(y, mo - 1, d, h, mi, se || 0));
}

function derFromPem(pem: string): Uint8Array | null {
  const m = pem.match(/-----BEGIN CERTIFICATE-----([\s\S]+?)-----END CERTIFICATE-----/);
  if (!m) return null;
  const bin = atob(m[1].replace(/\s/g, ""));
  return Uint8Array.from(bin, (c) => c.charCodeAt(0));
}

/** Reads the first certificate in a PEM bundle, or null when it isn't one. */
export function parseCertificate(pem: string): CertInfo | null {
  try {
    const b = derFromPem(pem);
    if (!b) return null;
    const [tbs] = kids(b, tlv(b, 0));
    const f = kids(b, tbs);
    const o = f[0].tag === 0xa0 ? 1 : 0;
    const issuerName = f[o + 2];
    const validity = kids(b, f[o + 3]);
    const subject = f[o + 4];
    const dnsNames: string[] = [];
    const extWrap = f.find((t) => t.tag === 0xa3);
    if (extWrap) {
      for (const ext of kids(b, kids(b, extWrap)[0])) {
        const parts = kids(b, ext);
        if (!sameBytes(b, parts[0], OID_SAN)) continue;
        const octets = parts[parts.length - 1];
        for (const gn of kids(b, tlv(b, octets.start))) if (gn.tag === 0x82) dnsNames.push(text(b, gn));
      }
    }
    return {
      notAfter: time(b, validity[1]),
      dnsNames,
      commonName: nameAttr(b, subject, OID_CN),
      issuer: nameAttr(b, issuerName, OID_O) ?? nameAttr(b, issuerName, OID_CN),
    };
  } catch {
    return null;
  }
}
