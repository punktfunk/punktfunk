// Which fingerprints a dial holds its host to: the saved record's, or an advert's for a host
// this device has not saved a pin of.

import Foundation

/// The two fingerprints a dial names its host by: `name`, its P-256 one, and `pq`, the ML-DSA-87
/// certificate it must show.
public struct HostPins: Equatable, Sendable {
    public let name: Data
    public let pq: PQPin?

    public init(name: Data, pq: PQPin?) { (self.name, self.pq) = (name, pq) }

    /// The fingerprint of the certificate the host is held to, and the one to show a person who
    /// compares it with the host's. Beside `pq`, `name` is only a claim: any host can state it.
    public var certificate: Data { pq?.sha256 ?? name }

    /// From an advert's or a link's hex; nil without a readable `fp`.
    public init?(fp: String?, pq: String?) {
        func pin(_ hex: String?) -> Data? {
            hex.flatMap { Data(hexString: $0) }.flatMap { $0.count == 32 ? $0 : nil }
        }
        guard let name = pin(fp) else { return nil }
        self.init(name: name, pq: pin(pq).map { PQPin(sha256: $0, confirmed: false) })
    }
}

public extension [StoredHost] {
    /// What a dial of `host` names it by, with these records saved. A saved pin speaks alone: a
    /// record with no ML-DSA-87 pin dials without one, and `stated`, an advert's or a link's,
    /// never fills it in, because nothing vouches for that. `stated` speaks for a host with no
    /// saved pin. When it gives the name of another record here, that record's pins stand, so
    /// nobody takes a paired host's place by its name. nil: no pin at all.
    func pins(for host: StoredHost, stated: HostPins? = nil) -> HostPins? {
        if let name = host.pinnedSHA256 {
            // The copy in hand may predate a connect, or name a record that folded into another.
            let record = first { $0.id == host.id } ?? first { $0.pinnedSHA256 == name } ?? host
            return HostPins(name: name, pq: record.pqPin.flatMap { $0.sha256.count == 32 ? $0 : nil })
        }
        if let known = first(where: { $0.pinnedSHA256 != nil && $0.pinnedSHA256 == stated?.name }) {
            return pins(for: known)
        }
        return stated
    }
}
