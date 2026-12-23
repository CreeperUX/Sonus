/// How far the automatic quality is lowered, for the songs to come (rule S2): one step for a song that waited for data for
/// 4.5 s, one back after two songs in a row that did not. The device changes the network, or the user the setting: anew.
struct AutoQuality: Equatable {
    static let patience = 4.5 // seconds
    private(set) var lowered = 0
    private var smooth = 0
    private var waited = false

    /// Another song begins, by itself or by hand.
    mutating func begin() { waited = false }
    /// The song waited for `patience`: one step for one song, however often it does. `most`: as far as the setting goes.
    mutating func wait(most: Int) {
        guard !waited else { return }
        waited = true; smooth = 0
        lowered = min(lowered + 1, most)
    }
    /// The song played to its end.
    mutating func end() {
        if waited { smooth = 0 } else if lowered > 0 {
            smooth += 1
            if smooth == 2 { lowered -= 1; smooth = 0 }
        }
        waited = false
    }
}
