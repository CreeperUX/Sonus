import Foundation
import Network
import Testing
import SonusCore

private typealias Object = [String: Any]
private let localID = "swift-device"

/// A loopback WebSocket peer. Messages go through URLSession's real handshake and framing.
@MainActor private final class Peer {
    private let listener: NWListener
    private(set) var connections: [NWConnection] = []
    private(set) var frames: [Object] = []
    private(set) var goodbyes = 0

    init() throws {
        let options = NWProtocolWebSocket.Options()
        options.autoReplyPing = true
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        parameters.defaultProtocolStack.applicationProtocols.insert(options, at: 0)
        listener = try NWListener(using: parameters)
        listener.newConnectionHandler = { [weak self] connection in
            MainActor.assumeIsolated {
                guard let self else { connection.cancel(); return }
                self.connections.append(connection)
                connection.start(queue: .main)
                self.read(connection)
            }
        }
        listener.start(queue: .main)
    }

    func link() async throws -> ConnectLink {
        try await until { (self.listener.port?.rawValue ?? 0) > 0 }
        let port = try #require(listener.port?.rawValue)
        let url = try #require(URL(string: "http://127.0.0.1:\(port)/rest/connect?protocol=1&apiKey=test"))
        return ConnectLink(url: url, deviceID: localID, name: "Kitchen")
    }

    private func read(_ connection: NWConnection) {
        connection.receiveMessage { [weak self] data, context, _, error in
            MainActor.assumeIsolated {
                guard let self, error == nil,
                      let metadata = context?.protocolMetadata(definition: NWProtocolWebSocket.definition) as? NWProtocolWebSocket.Metadata else { return }
                if metadata.opcode == .close {
                    if metadata.closeCode == .protocolCode(.normalClosure) { self.goodbyes += 1 }
                    return
                }
                if let data, let json = try? JSONSerialization.jsonObject(with: data) as? Object {
                    self.frames.append(json)
                }
                self.read(connection)
            }
        }
    }

    func send(_ message: Object) throws {
        let connection = try #require(connections.last)
        let data = try JSONSerialization.data(withJSONObject: message)
        let context = NWConnection.ContentContext(identifier: "json", metadata: [NWProtocolWebSocket.Metadata(opcode: .text)])
        connection.send(content: data, contentContext: context, completion: .contentProcessed { _ in })
    }

    func replace(_ code: UInt16) throws {
        let connection = try #require(connections.last)
        let metadata = NWProtocolWebSocket.Metadata(opcode: .close)
        metadata.closeCode = .privateCode(code)
        let context = NWConnection.ContentContext(identifier: "replaced", metadata: [metadata])
        connection.send(content: Data(), contentContext: context, completion: .contentProcessed { _ in })
    }

    func stop() {
        listener.cancel()
        connections.forEach { $0.cancel() }
    }
}

@MainActor private func until(_ condition: () -> Bool, sourceLocation: SourceLocation = #_sourceLocation) async throws {
    let deadline = ContinuousClock.now.advanced(by: .seconds(5))
    while !condition() && ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(5)) }
    try #require(condition(), sourceLocation: sourceLocation)
}

private func session(_ rev: Int = 7) -> Object {
    ["rev": rev, "activeDevice": localID, "lastDevice": ["id": localID, "name": "Kitchen"],
     "current": ["key": "q3", "trackId": "song"], "playing": true, "positionMs": 2_500, "at": 10_000, "durationMs": 12_000,
     "now": ["title": "Remote song", "coverArt": "remote-cover"], "context": ["label": "Album"], "next": "next-song",
     "mode": "shuffleTracks", "stopAfterCurrent": false]
}

private func welcome(_ rev: Int = 7) -> Object {
    ["type": "welcome", "version": 2, "deviceId": localID, "serverTime": 13_000, "session": session(rev),
     "devices": [["id": localID, "name": "Kitchen", "canPlay": true], ["id": "remote-1", "name": "Remote", "canPlay": false]],
     "queue": ["queueRev": rev, "order": ["past", "atPointer", "a", "a"], "pointer": 1,
               "manual": [["key": "q8", "trackId": "by-hand"]]] as Object]
}

@MainActor struct ConnectTests {
    @Test func snapshotsAndWireCommands() async throws {
        let peer = try Peer()
        defer { peer.stop() }
        let link = try await peer.link()
        defer { link.stop() }
        var states: [ConnectState] = [], queues: [[String]] = [], devices: [[ConnectDevice]] = []
        var availability: [Bool] = [], volume: [Double] = [], errors: [String] = []
        link.onState = { states.append($0) }
        var keys: [String] = []
        link.onQueueSnapshot = { entries, _ in keys = entries.map(\.id) }
        link.onQueue = { queues.append($0) }
        link.onDevices = { devices.append($0) }
        link.onAvailability = { availability.append($0) }
        link.onVolume = { volume.append($0) }
        link.onError = { errors.append($0) }
        link.start()
        link.start()
        try await until { peer.frames.count == 1 }
        let hello = peer.frames[0]
        #expect(hello["type"] as? String == "hello")
        #expect(hello["deviceId"] as? String == localID)
        #expect(hello["name"] as? String == "Kitchen")
        #expect(hello["canPlay"] as? Bool == true)
        #expect(availability.isEmpty)
        try peer.send(welcome())
        try await until { states.count == 1 }
        let first = states[0]
        #expect(first.key == "q3" && first.trackID == "song" && first.activeDevice == localID)
        #expect(first.lastDeviceName == "Kitchen" && first.playing && first.revision == 7)
        #expect(first.duration == 12 && (5.5..<6.5).contains(first.position))
        #expect(first.now?.title == "Remote song" && first.now?.coverArt == "remote-cover")
        #expect(first.mode == .shuffleTracks && first.stopAfterCurrent == false && first.contextLabel == "Album" && first.nextID == "next-song")
        #expect(keys == ["q8", "c2:a", "c3:a"])
        #expect(devices.first?.first?.volume == 1 && devices.first?.first?.muted == false)
        #expect(queues == [["by-hand", "a", "a"]])
        #expect(devices.first?.map(\.canPlay) == [true, false])
        #expect(availability == [true])

        link.command("seek", ["positionMs": 1725])
        link.report("position", key: "old-key", position: 100)
        link.report("position", key: "q3", position: 1.2346)
        try await until { peer.frames.count == 3 }
        #expect(peer.frames[1]["type"] as? String == "command" && peer.frames[1]["action"] as? String == "seek")
        #expect(peer.frames[1]["positionMs"] as? Int == 1725)
        #expect(peer.frames[2]["type"] as? String == "report" && peer.frames[2]["event"] as? String == "position")
        #expect(peer.frames[2]["rev"] as? Int == 7 && peer.frames[2]["positionMs"] as? Int == 1235)
        #expect(peer.frames[2]["key"] as? String == "q3")

        try peer.send(["type": "session", "serverTime": 13_000, "session": session(4)])
        try peer.send(["type": "queue", "queue": ["queueRev": 4, "order": ["stale"], "pointer": -1, "manual": []] as Object])
        var pastEnd = session(8)
        pastEnd["positionMs"] = 13_000
        try peer.send(["type": "session", "serverTime": 60_000, "session": pastEnd])
        var empty = session(9)
        for field in ["current", "lastDevice", "activeDevice"] { empty[field] = NSNull() }
        empty["playing"] = false
        try peer.send(["type": "session", "serverTime": 60_000, "session": empty])
        try peer.send(["type": "queue", "queue": ["queueRev": 9, "order": [], "pointer": -1, "manual": []] as Object])
        try peer.send(["type": "devices", "devices": []])
        try peer.send(["type": "deviceCommand", "action": "volume", "volume": 0.6])
        try peer.send(["type": "deviceCommand", "action": "volume", "muted": true])
        try peer.send(["type": "deviceCommand", "action": "volume", "muted": false])
        try peer.send(["type": "error", "code": "stale", "message": "old report"])
        try peer.send(["type": "error", "code": "notActive", "message": "transferred"])
        try peer.send(["type": "error", "code": "nothing", "message": "Empty queue"])
        try await until { errors.last == "Empty queue" && peer.frames.count >= 6 }
        #expect(states.map(\.revision) == [7, 8, 9])
        #expect(states[1].position == 13 && states[2].position == 2.5)
        #expect(states[2].key == nil && states[2].trackID == nil && states[2].activeDevice == nil && states[2].lastDeviceName == nil)
        #expect(queues == [["by-hand", "a", "a"], []] && devices.last == [])
        #expect(volume == [0.6, 0, 0.6])
        #expect(peer.frames[4]["type"] as? String == "device" && peer.frames[4]["muted"] as? Bool == true)
        #expect(errors == ["Empty queue"])
        link.stop()
        try await until { peer.goodbyes == 1 }
        #expect(availability == [true, false])
    }

    @Test(arguments: [UInt16(4000), 4001])
    func reconnectResumesOnceAndAcceptsResetRevisions(closeCode: UInt16) async throws {
        let peer = try Peer()
        defer { peer.stop() }
        let link = try await peer.link()
        defer { link.stop() }
        var revisions: [Int] = [], availability: [Bool] = []
        link.onAvailability = { availability.append($0) }
        link.onState = { revisions.append($0.revision) }
        link.onResume = { (true, 8.25) }
        link.start()
        try await until { peer.frames.count == 1 }
        #expect(peer.frames[0]["resume"] == nil)
        try peer.send(welcome())
        try await until { revisions == [7] }
        peer.connections[0].forceCancel()
        try await until { peer.frames.count == 2 }
        let resume = try #require(peer.frames[1]["resume"] as? Object)
        #expect(resume["rev"] as? Int == 7 && resume["playing"] as? Bool == true && resume["positionMs"] as? Int == 8250)
        try peer.send(welcome(1))
        try await until { revisions == [7, 1] }
        #expect(availability == [true, false, true])
        var replaced = false
        link.onReplaced = { replaced = true }
        try peer.replace(closeCode)
        try await until { availability.last == false && replaced }
        try await Task.sleep(for: .milliseconds(1250))
        #expect(peer.connections.count == 2)
        link.start()
        try await until { peer.frames.count == 3 }
        #expect(peer.frames[2]["resume"] == nil)
    }

    @Test func stopDuringWelcomeGuardsRemainingCallbacksAndPendingRetry() async throws {
        let peer = try Peer()
        defer { peer.stop() }
        let link = try await peer.link()
        defer { link.stop() }
        var revisions: [Int] = [], queues = 0, devices = 0
        link.onState = { revisions.append($0.revision) }
        link.onQueue = { _ in queues += 1 }
        link.onDevices = { [weak link] _ in
            devices += 1
            if devices == 1 { link?.stop(); link?.start() }
        }
        link.start()
        try await until { peer.frames.count == 1 }
        try peer.send(welcome(8))
        try await until { peer.frames.count == 2 }
        #expect(revisions.isEmpty && queues == 0)
        try peer.send(welcome(2))
        try await until { revisions == [2] }
        #expect(queues == 1)
        var offline = false
        link.onAvailability = { [weak link] online in
            if !online { offline = true; link?.stop() }
        }
        peer.connections[1].forceCancel()
        try await until { offline }
        try await Task.sleep(for: .milliseconds(1250))
        #expect(peer.connections.count == 2)
    }
}
