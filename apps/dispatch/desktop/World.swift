import Foundation

struct Station: Codable, Identifiable, Equatable, Sendable {
    let id, x, y, capacity: UInt32
    var version: UInt64?
    var closed: Bool?
    var name: String?

    var label: String { name ?? "Point #\(id)" }
    var available: Bool { closed != true && capacity > 0 }
}

struct Snapshot: Codable, Equatable, Sendable {
    let points: [Station]

    static let sample = Snapshot(points: [
        Station(id: 3, x: 10, y: 10, capacity: 0, version: 0),
        Station(id: 7, x: 9, y: 10, capacity: 1, version: 0),
        Station(id: 11, x: 11, y: 10, capacity: 1, version: 0),
    ])

    static func read(_ url: URL) throws -> Snapshot {
        let decoded = try JSONDecoder().decode(Self.self, from: Data(contentsOf: url))
        var ids = Set<UInt32>()
        for point in decoded.points {
            guard point.x <= 32767, point.y <= 32767 else { throw InputError.coordinates }
            guard ids.insert(point.id).inserted else { throw InputError.duplicate(point.id) }
        }
        return decoded
    }

    func write(_ url: URL) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        try encoder.encode(self).write(to: url, options: .atomic)
    }
}

enum InputError: LocalizedError {
    case coordinates, radius, duplicate(UInt32)
    var errorDescription: String? {
        switch self {
        case .coordinates: return "East and north must be whole numbers from 0 to 32767."
        case .radius: return "Radius must be a whole number from 0 to 65535."
        case .duplicate(let id): return "Point #\(id) appears more than once."
        }
    }
}

struct Search: Sendable {
    let east, north, radius: UInt32

    static let sample = Search()
    private init() {
        east = 10
        north = 10
        radius = 1
    }

    init(_ x: String, _ y: String, _ r: String) throws {
        guard let x = UInt32(x), let y = UInt32(y), x <= 32767, y <= 32767 else {
            throw InputError.coordinates
        }
        guard let r = UInt32(r), r <= 65535 else { throw InputError.radius }
        east = x
        north = y
        radius = r
    }
}

struct Results: Sendable {
    let snapshot: Snapshot
    let query: Search
    let winner: Station?
    let eligible: Set<UInt32>
    let bounds: CGRect

    init(_ snapshot: Snapshot, _ query: Search) {
        self.snapshot = snapshot
        self.query = query
        let input = DispatchQuery(x: query.east, y: query.north, radiusSquared: query.radius * query.radius)
        var x = query.east, y = query.north, maxX = x, maxY = y
        var minimum = DispatchRank(distance: UInt32.max, id: 0)
        var matches = Set<UInt32>()
        for p in snapshot.points {
            let point = DispatchPoint(id: p.id, x: p.x, y: p.y, capacity: p.capacity,
                                      closed: p.closed == true ? 1 : 0)
            let rank = score(point, input)
            if rank.distance != UInt32.max { matches.insert(rank.id) }
            minimum = best(minimum, rank)
            x = min(x, p.x)
            y = min(y, p.y)
            maxX = max(maxX, p.x)
            maxY = max(maxY, p.y)
        }
        eligible = matches
        bounds = CGRect(x: Int(x), y: Int(y), width: Int(maxX - x), height: Int(maxY - y))
        winner = minimum.distance == UInt32.max ? nil : snapshot.points.first { $0.id == minimum.id }
    }
}
