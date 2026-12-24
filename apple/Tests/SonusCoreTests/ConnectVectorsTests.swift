import Foundation
import Testing
@testable import SonusCore

/// The protocol's vectors (docs/protocol/connect-vectors.json), replayed twice: through what this client knows of the session
/// and does about it, and through its own queue for servers without Connect.
struct ConnectVectorsTests {
    typealias Fields = [String: Any]

    struct Vector: CustomTestStringConvertible, @unchecked Sendable {
        let name: String, random: [Int], steps: [Fields], library: [String: Fields]
        var testDescription: String { name }
    }
    static let vectors: [Vector] = {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        guard let data = try? Data(contentsOf: root.appendingPathComponent("docs/protocol/connect-vectors.json")),
              let file = try? JSONSerialization.jsonObject(with: data) as? Fields, let cases = file["cases"] as? [Fields],
              let library = file["library"] as? [String: Fields] else { return [] }
        return cases.map { Vector(name: $0["name"] as? String ?? "", random: $0["random"] as? [Int] ?? [], steps: $0["steps"] as? [Fields] ?? [], library: library) }
    }()

    @Test func theyAreThere() { #expect(Self.vectors.count >= 20 && Self.vectors.allSatisfy { !$0.steps.isEmpty }) }

    // MARK: The session as this client knows it

    private struct Client {
        var model: ConnectModel
        var player = SessionFollow.Player()
        var connected = false
        mutating func receive(_ message: Fields) throws -> ConnectModel.Change? { model.receive(try JSONSerialization.data(withJSONObject: message)) }
    }
    private func same(_ a: Fields, _ b: Fields) -> Bool { NSDictionary(dictionary: a).isEqual(to: b) }
    private func text(_ value: Any?) -> String? { value as? String }

    @Test(arguments: ConnectVectorsTests.vectors) func thisClientFollows(_ vector: Vector) throws {
        var clients: [String: Client] = [:], names: [String: String] = [:]
        for (n, step) in vector.steps.enumerated() {
            let place = Comment(rawValue: "step \(n + 1)"), at = try #require(step["at"] as? Double)
            let expect = try #require(step["expect"] as? Fields), replies = expect["replies"] as? [Fields] ?? []
            let session = try #require(expect["session"] as? Fields), queue = try #require(expect["queue"] as? Fields)
            let sender = text(step["from"]) ?? "", message = step["send"] as? Fields
            let errors = replies.filter { text($0["to"]) == sender }.compactMap { $0["msg"] as? Fields }.filter { text($0["type"]) == "error" }
            let codes = Set(errors.compactMap { text($0["code"]) })

            if let message, text(message["type"]) == "hello" {
                let id = text(message["deviceId"]) ?? ""
                var client = clients[id] ?? Client(model: ConnectModel(deviceID: id))
                client.connected = !replies.contains { $0["reply"] != nil }
                let resume = message["resume"] as? Fields
                if client.connected, let name = text(message["name"]) {
                    names[id] = name
                    var going: (state: ConnectState, playing: Bool, position: Double)?
                    if let resume, let state = client.model.state { going = (state, resume["playing"] as? Bool ?? false, (resume["positionMs"] as? Double ?? 0) / 1000) }
                    let ours = ConnectMessage.hello(deviceID: id, name: name, kind: text(message["kind"]) ?? "other", client: text(message["client"]) ?? "",
                                                    volume: message["volume"] as? Double ?? 1, muted: message["muted"] as? Bool ?? false, resume: going)
                    // (This client can always play; the vectors have a device that only controls the others.)
                    #expect(same(ours.filter { message[$0.key] != nil && !["resume", "canPlay"].contains($0.key) }, message.filter { !["resume", "canPlay"].contains($0.key) }), place)
                    if let resume, let sent = ours["resume"] as? Fields {
                        #expect(same(sent.filter { !["key", "rev"].contains($0.key) }, resume.filter { !["key", "rev"].contains($0.key) }), place)
                        // (The clients here hear everything; the vectors have a device that was gone before the last messages reached it.)
                        let known = client.model.state?.revision ?? -1
                        #expect(sent["rev"] as? Int == known && resume["rev"] as? Int ?? .max <= known, place)
                        #expect(text(sent["key"]) == client.model.state?.key, place)
                    }
                }
                clients[id] = client
            }
            if let message, text(message["type"]) == "command", let action = text(message["action"]), let client = clients[sender] {
                let fields = message.filter { !["type", "action"].contains($0.key) }
                #expect(same(ConnectMessage.command(action, fields), message), place)
                // The keys it sends are those its own queue lists, unless the queue moved on meanwhile.
                let listed = Set(client.model.queue.entries.map(\.id))
                if action == "jump", codes.isEmpty { #expect(listed.contains(text(message["entry"]) ?? ""), place) }
                if action == "move", codes.isEmpty { #expect(Set(message["order"] as? [String] ?? []) == listed, place) }
                if action == "remove", codes.isEmpty { #expect(listed.isSuperset(of: message["entries"] as? [String] ?? []), place) }
            }
            if let message, text(message["type"]) == "report", let event = text(message["event"]), event != "heard", let key = text(message["key"]) {
                let position = (message["positionMs"] as? Double ?? 0) / 1000, revision = message["rev"] as? Int ?? 0
                let ours = ConnectMessage.report(event, key: key, position: position, revision: revision,
                                                 duration: (message["durationMs"] as? Double).map { $0 / 1000 }, heard: message["heard"] as? Fields)
                #expect(same(ours ?? [:], message.filter { !["ref", "now"].contains($0.key) }), place)
                if codes.isEmpty || codes == ["unplayable"], ["loaded", "playing", "paused", "position", "ended", "failed"].contains(event) {
                    #expect(clients[sender]?.model.isActive == true && clients[sender]?.player.key == key, place)
                }
                switch clients[sender]?.player.key == key ? event : "" {
                case "playing": clients[sender]?.player.phase = .playing; clients[sender]?.player.position = position
                case "paused": clients[sender]?.player.phase = .paused; clients[sender]?.player.position = position
                case "position": clients[sender]?.player.position = position
                case "ended":
                    clients[sender]?.player.phase = .ended; clients[sender]?.player.position = position
                    let play = clients[sender]?.model.state?.play
                    clients[sender]?.player.play = play
                case "failed": clients[sender]?.player.phase = .failed
                default: break
                }
            }
            if let gone = text(step["drop"]) ?? text(step["leave"]) { clients[gone]?.connected = false; clients[gone]?.model.disconnect() }

            // What the server sends: the answers, then the new state to everybody.
            for reply in replies {
                if let gone = text(reply["close"]) { clients[gone]?.connected = false; clients[gone]?.model.disconnect(); continue }
                guard let to = text(reply["to"]), let answer = reply["msg"] as? Fields else { continue }
                let change = try clients[to]?.receive(answer), ref = text(answer["ref"])
                switch text(answer["type"]) {
                case "ack": #expect(change == .answer(ref: ref ?? "", ConnectAnswer(revision: answer["rev"] as? Int)), place)
                case "error":
                    let failure = ConnectFailure(code: text(answer["code"]) ?? "", message: text(answer["message"]) ?? "")
                    let wanted: ConnectModel.Change = ref.map { ConnectModel.Change.answer(ref: $0, ConnectAnswer(failure: failure)) } ?? .failure(failure)
                    #expect(change == wanted, place)
                    #expect(failure.isQuiet == ["stale", "notActive"].contains(failure.code), place)
                case "deviceCommand": #expect(change == .volume(answer["volume"] as? Double, muted: answer["muted"] as? Bool), place)
                default: Issue.record("an answer this test does not know")
                }
            }
            let listed = expect["devices"] as? [String] ?? []
            let devices: [Fields] = listed.map { ["id": $0, "name": names[$0] ?? $0, "canPlay": true] }
            for id in clients.keys where clients[id]?.connected == true {
                if text(message?["type"]) == "hello", sender == id {
                    let change = try clients[id]?.receive(["type": "welcome", "version": 2, "deviceId": id, "serverTime": at, "can": ["counts"],
                                                           "session": session, "queue": queue, "devices": devices])
                    #expect(change == .welcome(explicitGoodbye: false), place)
                } else {
                    _ = try clients[id]?.receive(["type": "queue", "queue": queue])
                    _ = try clients[id]?.receive(["type": "session", "serverTime": at, "session": session])
                    _ = try clients[id]?.receive(["type": "devices", "serverTime": at, "devices": devices])
                }
                let client = try #require(clients[id]), state = try #require(client.model.state)
                let current = session["current"] as? Fields, playing = session["playing"] as? Bool ?? false
                #expect(state.revision == session["rev"] as? Int && state.play == session["play"] as? Int && state.playing == playing, place)
                #expect(state.key == text(current?["key"]) && state.trackID == text(current?["trackId"]) && state.nextID == text(session["next"]), place)
                #expect(state.activeDevice == text(session["activeDevice"]) && client.model.isActive == (text(session["activeDevice"]) == id), place)
                #expect(state.mode.rawValue == text(session["mode"]) && state.stopAfterCurrent == session["stopAfterCurrent"] as? Bool, place)
                let context = session["context"] as? Fields
                #expect(state.context?.label == context.map { text($0["label"]) ?? "" }, place)
                let order = queue["order"] as? [String] ?? [], pointer = queue["pointer"] as? Int ?? -1
                let byHand = (queue["manual"] as? [Fields] ?? []).compactMap { text($0["key"]) }
                let rest = order.indices.dropFirst(pointer + 1).map { "c\($0):\(order[$0])" }
                #expect(client.model.queue.entries.map(\.id) == byHand + rest && client.model.devices.map(\.id) == listed, place)

                let reported = session["positionMs"] as? Double ?? 0, since = session["at"] as? Double ?? 0, length = session["durationMs"] as? Double ?? 0
                let moved = playing ? min(reported + max(0, at - since), length > 0 ? max(length, reported) : .infinity) : reported
                let want = state.position(at: at)
                #expect(abs(want - moved / 1000) < 0.000_001, place)

                // The player of each device does what the session says.
                var player = client.player
                if player.phase == .failed, !playing { player.phase = .held }
                let step = SessionFollow.step(state, deviceID: id, player: player, want: want)
                guard client.model.isActive, let key = state.key, let trackID = state.trackID else {
                    #expect(step == (player.key == nil ? .idle : .stop), place)
                    clients[id]?.player = .init(); continue
                }
                switch step {
                case .load:
                    #expect(step == .load(key: key, trackID: trackID, at: want, play: playing), place)
                    #expect(key != player.key || player.phase == .ended || player.phase == .held, place)
                    player = .init(key: key, phase: playing ? .playing : .paused, position: want)
                case .adjust(let seek, let play):
                    #expect(key == player.key && play == playing, place)
                    if let seek { player.position = seek }
                    player.phase = play ? .playing : .paused
                    #expect(abs(player.position - want) <= 1.5, place)
                case .idle: #expect(key == player.key && [.ended, .failed, .held].contains(player.phase), place)
                case .stop: Issue.record("the active device stops")
                }
                clients[id]?.player = player
            }
        }
    }

    // MARK: This app's own queue

    @Test(arguments: ConnectVectorsTests.vectors) func theOwnQueueIsTheSame(_ vector: Vector) throws {
        var queue = LocalQueue(), draws = vector.random[...]
        queue.random = { n in draws.isEmpty ? 0 : draws.removeFirst() % n }
        func known(_ value: Any?) -> [String] { (value as? [String] ?? []).filter { vector.library[$0] != nil } }
        func group(_ mode: PlaybackOrder) -> LocalQueue.Group { { vector.library[$0]?[mode == .shuffleAlbums ? "albumId" : "folder"] as? String ?? "" } }
        var before: Fields = [:]
        for (n, step) in vector.steps.enumerated() {
            let place = Comment(rawValue: "step \(n + 1)"), expect = try #require(step["expect"] as? Fields)
            let message = step["send"] as? Fields ?? [:], action = text(message["action"]) ?? text(message["event"]) ?? ""
            let refused = (expect["replies"] as? [Fields] ?? []).compactMap { $0["msg"] as? Fields }
                .contains { text($0["type"]) == "error" && text($0["code"]) != "unplayable" }
            let session = try #require(expect["session"] as? Fields)
            if !refused || action == "remove" {
                switch action {
                case "playContext":
                    let ids = message["ids"] as? [String] ?? [], start = text(message["startId"])
                    let index = (message["startIndex"] as? Int).flatMap { ids.indices.contains($0) && ids[$0] == start ? known(Array(ids.prefix($0))).count : nil }
                    let shuffle = message["shuffle"] as? Bool ?? false
                    let mode = shuffle && !queue.mode.arranged ? .shuffleTracks : queue.mode
                    queue.start(known(ids), at: start, index: index, shuffle: shuffle, arranged: mode.grouped && message["order"] != nil ? known(message["order"]) : nil, group: group(mode))
                case "mode":
                    let mode = try #require(PlaybackOrder(rawValue: text(message["mode"]) ?? ""))
                    queue.setMode(mode, arranged: message["order"] == nil ? nil : known(message["order"]), group: group(mode))
                case "play": if queue.current == nil { queue.next() }
                case "next", "failed": queue.next()
                case "ended": queue.next(ended: true)
                case "previous":
                    let at = step["at"] as? Double ?? 0, playing = before["playing"] as? Bool ?? false
                    let position = (before["positionMs"] as? Double ?? 0) + (playing ? at - (before["at"] as? Double ?? 0) : 0)
                    if position <= 3000 || message["force"] as? Bool == true { queue.previous() }
                case "jump": _ = queue.jump(text(message["entry"]) ?? "")
                case "add": queue.add(known(message["ids"]), next: message["next"] as? Bool ?? false)
                case "move":
                    let move = try #require(QueueMove(snapshot: queue.entries, order: message["order"] as? [String] ?? [],
                                                      keys: message["keys"] as? [String] ?? [], manual: message["manual"] as? Bool ?? false))
                    let moved = queue.move(move)
                    #expect(moved, place)
                case "remove": queue.remove(message["entries"] as? [String] ?? [])
                case "clear": queue.clear(manual: message["manual"] as? Bool ?? false)
                case "stopAfterCurrent": queue.stopAfterCurrent = message["on"] as? Bool ?? false
                default: break
                }
            }
            before = session
            let wanted = try #require(expect["queue"] as? Fields), current = session["current"] as? Fields
            #expect(queue.order == wanted["order"] as? [String] && queue.pointer == wanted["pointer"] as? Int, place)
            #expect(queue.entries.filter(\.manual).map(\.id) == (wanted["manual"] as? [Fields] ?? []).compactMap { text($0["key"]) }, place)
            #expect(queue.entries.filter(\.manual).map(\.trackID) == (wanted["manual"] as? [Fields] ?? []).compactMap { text($0["trackId"]) }, place)
            #expect(queue.current == text(current?["trackId"]) && queue.currentKey == text(current?["key"]), place)
            #expect(queue.following == text(session["next"]) && queue.mode.rawValue == text(session["mode"]), place)
            #expect(queue.stopAfterCurrent == session["stopAfterCurrent"] as? Bool, place)
        }
    }
}
