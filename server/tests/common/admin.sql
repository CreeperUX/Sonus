-- The tables the management API's tests need beyond `database.rs` and `library.sql`, as the frozen Navidrome
-- (0.64.2-sonus.10) makes them: the CREATE statements of a database the fork made (tools/fixtures), unchanged. The
-- simpler `library` and `user_library` of `database.rs` are dropped first and made here as Navidrome has them.
DROP TABLE user_library;
DROP TABLE library;
CREATE TABLE library (
			id integer primary key autoincrement,
			name text not null unique,
			path text not null unique,
			remote_path text null default '',
			last_scan_at datetime not null default '0000-00-00 00:00:00',
			updated_at datetime not null default current_timestamp,
			created_at datetime not null default current_timestamp
		, last_scan_started_at datetime default '0000-00-00 00:00:00' not null, full_scan_in_progress boolean default false not null, total_songs integer default 0 not null, total_albums integer default 0 not null, total_artists integer default 0 not null, total_folders integer default 0 not null, total_files integer default 0 not null, total_missing_files integer default 0 not null, total_size integer default 0 not null, total_duration real DEFAULT 0, default_new_users boolean DEFAULT false);
CREATE TABLE user_library (
			user_id VARCHAR(255) NOT NULL,
			library_id INTEGER NOT NULL,
			PRIMARY KEY (user_id, library_id),
			FOREIGN KEY (user_id) REFERENCES user(id) ON DELETE CASCADE,
			FOREIGN KEY (library_id) REFERENCES library(id) ON DELETE CASCADE
		);
CREATE TABLE media_file_artists(
    	media_file_id varchar not null
				references media_file (id)
	    		 	on delete cascade,
    	artist_id varchar not null
				references artist (id)
	    		 	on delete cascade,
    	role varchar default '' not null,
    	sub_role varchar default '' not null,
    	constraint artist_tracks
    	    			unique (artist_id, media_file_id, role, sub_role)
);
CREATE INDEX media_file_artists_role
	on media_file_artists (role);
CREATE INDEX media_file_artists_media_file_id_role
    ON media_file_artists (media_file_id, role);
CREATE TABLE "album_artists"
(
    album_id  varchar not null
        REFERENCES album (id)
            ON DELETE CASCADE,
    artist_id varchar not null
        REFERENCES artist (id)
            ON DELETE CASCADE,
    role      varchar default '' not null,
    sub_role  varchar default '' not null,
    CONSTRAINT album_artists
        UNIQUE (artist_id, album_id, role, sub_role)
);
CREATE INDEX album_artists_album_id
    ON album_artists (album_id);
CREATE INDEX album_artists_role
    ON album_artists (role);
CREATE TABLE library_tag (
			tag_id VARCHAR NOT NULL,
			library_id INTEGER NOT NULL,
			album_count INTEGER DEFAULT 0 NOT NULL,
			media_file_count INTEGER DEFAULT 0 NOT NULL,
			PRIMARY KEY (tag_id, library_id),
			FOREIGN KEY (tag_id) REFERENCES tag(id) ON DELETE CASCADE,
			FOREIGN KEY (library_id) REFERENCES library(id) ON DELETE CASCADE
		);
CREATE INDEX idx_library_tag_tag_id ON library_tag(tag_id);
CREATE INDEX idx_library_tag_library_id ON library_tag(library_id);
CREATE TABLE plugin (
    id TEXT PRIMARY KEY,
    path TEXT NOT NULL,
    manifest JSONB NOT NULL,
    config JSONB,
    users JSONB,
    all_users BOOL NOT NULL DEFAULT false,
    libraries JSONB,
    all_libraries BOOL NOT NULL DEFAULT false,
    enabled BOOL NOT NULL DEFAULT false,
    last_error TEXT,
    sha256 TEXT NOT NULL,
    created_at DATETIME NOT NULL,
    updated_at DATETIME NOT NULL
, allow_write_access BOOL NOT NULL DEFAULT false);
-- scanned, and no scan begun since (Go's zero time in last_scan_started_at: what ScanEnd leaves)
INSERT INTO library (id, name, path, last_scan_at, last_scan_started_at, updated_at, created_at, total_songs, total_missing_files, default_new_users)
VALUES (1, 'Music Library', '/music', '2026-11-30 09:00:00.5+01:00', '0001-01-01 00:00:00+00:00', '2026-11-30 09:00:01+01:00', '2026-11-01 08:00:00+01:00', 3, 2, true);
INSERT INTO transcoding (id, name, target_format, default_bit_rate, command)
VALUES ('tc-mp3', 'mp3 audio', 'mp3', 192, 'ffmpeg …'), ('tc-opus', 'opus audio', 'opus', 128, 'ffmpeg …');
