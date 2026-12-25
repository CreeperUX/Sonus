package com.creeperux.sonus.playback

import androidx.annotation.OptIn
import androidx.media3.common.PlaybackException
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.HttpDataSource

// What a failure of the player is about (rule T9 of docs/experience/README.md): the song, or the way to it.

/** The network, or a proxy whose server is gone: nothing that says anything about the song. */
@OptIn(UnstableApi::class)
internal fun PlaybackException.isNetwork(): Boolean = when (errorCode) {
    PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_FAILED, PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_TIMEOUT,
    PlaybackException.ERROR_CODE_IO_UNSPECIFIED -> true
    PlaybackException.ERROR_CODE_IO_BAD_HTTP_STATUS ->
        generateSequence<Throwable>(cause) { it.cause }.filterIsInstance<HttpDataSource.InvalidResponseCodeException>().any { it.responseCode in 502..504 }
    else -> false
}

/** The sound output (the speaker, a Bluetooth device that went away), or the decoder that another app took: the next song
 *  would fail as well. */
internal fun PlaybackException.isOutput(): Boolean = when (errorCode) {
    PlaybackException.ERROR_CODE_AUDIO_TRACK_INIT_FAILED, PlaybackException.ERROR_CODE_AUDIO_TRACK_WRITE_FAILED,
    PlaybackException.ERROR_CODE_AUDIO_TRACK_OFFLOAD_INIT_FAILED, PlaybackException.ERROR_CODE_AUDIO_TRACK_OFFLOAD_WRITE_FAILED,
    PlaybackException.ERROR_CODE_DECODING_RESOURCES_RECLAIMED -> true
    else -> false
}

/** The song came, and this device cannot decode it. */
internal fun PlaybackException.isDecoding(): Boolean = errorCode in 4001..4999 && !isOutput()

/** What came is no audio this device can read (or something else in the song's place, such as a sign-in page of the network). */
internal fun PlaybackException.isParsing(): Boolean = errorCode in 3001..3999
