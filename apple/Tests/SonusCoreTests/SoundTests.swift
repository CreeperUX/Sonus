import Testing

/// Every test that really plays, silent or into a probe: one at a time, over all their files. Several players that sound in one
/// process at once lose sound to each other, and a machine that is busy with ten of them is late for everything. (`.serialized`
/// holds for the suites inside, too; the tests that do not play run beside them.)
@Suite(.serialized) enum SoundTests {}
