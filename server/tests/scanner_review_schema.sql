-- The Navidrome tables scan-compare reads and writes, as tests/scanner_parsers.rs makes them.
CREATE TABLE library (id INTEGER PRIMARY KEY, name TEXT, path TEXT, remote_path TEXT,
                last_scan_at TEXT, updated_at TEXT, created_at TEXT, last_scan_started_at TEXT,
                full_scan_in_progress INTEGER, total_songs INTEGER, total_albums INTEGER,
                total_artists INTEGER, total_folders INTEGER, total_files INTEGER,
                total_missing_files INTEGER, total_size INTEGER, total_duration REAL, default_new_users INTEGER);
             INSERT INTO library VALUES (1,'Music','/m','', '0001-01-01 00:00:00+00:00','0001-01-01 00:00:00+00:00',
                '0001-01-01 00:00:00+00:00','0001-01-01 00:00:00+00:00',0,0,0,0,0,0,0,0,0.0,1);
             CREATE TABLE folder (id TEXT PRIMARY KEY, library_id INTEGER, path TEXT, name TEXT, missing INTEGER,
                parent_id TEXT, num_audio_files INTEGER, num_playlists INTEGER, image_files TEXT,
                images_updated_at TEXT, updated_at TEXT, created_at TEXT, hash TEXT);
             CREATE TABLE tag (id TEXT PRIMARY KEY, tag_name TEXT, tag_value TEXT);
             CREATE TABLE library_tag (tag_id TEXT, library_id INTEGER, album_count INTEGER DEFAULT 0,
                media_file_count INTEGER DEFAULT 0, PRIMARY KEY (tag_id, library_id));
             CREATE TABLE artist (id TEXT PRIMARY KEY, name TEXT, full_text TEXT, biography TEXT,
                small_image_url TEXT, medium_image_url TEXT, large_image_url TEXT, external_url TEXT,
                external_info_updated_at TEXT, order_artist_name TEXT, sort_artist_name TEXT,
                mbz_artist_id TEXT, missing INTEGER, similar_artists TEXT, updated_at TEXT,
                created_at TEXT, average_rating REAL, search_normalized TEXT, uploaded_image TEXT);
             CREATE TABLE library_artist (library_id INTEGER, artist_id TEXT, stats TEXT,
                PRIMARY KEY (library_id, artist_id));
             CREATE TABLE album (id TEXT PRIMARY KEY, name TEXT, embed_art_path TEXT, album_artist TEXT,
                min_year INTEGER, max_year INTEGER, compilation INTEGER, song_count INTEGER, duration REAL,
                genre TEXT, created_at TEXT, updated_at TEXT, full_text TEXT, album_artist_id TEXT,
                size INTEGER, description TEXT, small_image_url TEXT, medium_image_url TEXT,
                large_image_url TEXT, external_url TEXT, external_info_updated_at TEXT, date TEXT,
                min_original_year INTEGER, max_original_year INTEGER, original_date TEXT, release_date TEXT,
                releases INTEGER, order_album_name TEXT, order_album_artist_name TEXT, sort_album_name TEXT,
                sort_album_artist_name TEXT, catalog_num TEXT, comment TEXT, mbz_album_id TEXT,
                mbz_album_artist_id TEXT, mbz_album_type TEXT, mbz_album_comment TEXT, discs TEXT,
                library_id INTEGER, imported_at TEXT, missing INTEGER, mbz_release_group_id TEXT,
                tags TEXT, participants TEXT, folder_ids TEXT, explicit_status TEXT, average_rating REAL,
                search_participants TEXT, search_normalized TEXT, rg_album_gain REAL, rg_album_peak REAL);
             CREATE TABLE album_artists (album_id TEXT, artist_id TEXT, role TEXT, sub_role TEXT,
                PRIMARY KEY (artist_id, album_id, role, sub_role));
             CREATE TABLE album_tags (album_id TEXT, tag_id TEXT, PRIMARY KEY (album_id, tag_id));
             CREATE TABLE media_file (id TEXT PRIMARY KEY, path TEXT, title TEXT, album TEXT, artist TEXT,
                artist_id TEXT, album_artist TEXT, album_id TEXT, has_cover_art INTEGER, track_number INTEGER,
                disc_number INTEGER, year INTEGER, size INTEGER, suffix TEXT, duration REAL, bit_rate INTEGER,
                genre TEXT, compilation INTEGER, created_at TEXT, updated_at TEXT, full_text TEXT,
                album_artist_id TEXT, date TEXT, original_year INTEGER, original_date TEXT, release_year INTEGER,
                release_date TEXT, order_album_name TEXT, order_album_artist_name TEXT, order_artist_name TEXT,
                sort_album_name TEXT, sort_artist_name TEXT, sort_album_artist_name TEXT, sort_title TEXT,
                disc_subtitle TEXT, catalog_num TEXT, comment TEXT, order_title TEXT, mbz_recording_id TEXT,
                mbz_album_id TEXT, mbz_artist_id TEXT, mbz_album_artist_id TEXT, mbz_album_type TEXT,
                mbz_album_comment TEXT, mbz_release_track_id TEXT, channels INTEGER, lyrics TEXT,
                sample_rate INTEGER, library_id INTEGER, folder_id TEXT, pid TEXT, missing INTEGER,
                mbz_release_group_id TEXT, tags TEXT, participants TEXT, explicit_status TEXT,
                birth_time TEXT, rg_album_gain REAL, rg_album_peak REAL, rg_track_gain REAL,
                rg_track_peak REAL, average_rating REAL, search_participants TEXT, search_normalized TEXT,
                codec TEXT, probe_data TEXT, bpm INTEGER, bit_depth INTEGER);
             CREATE TABLE media_file_artists (media_file_id TEXT, artist_id TEXT, role TEXT, sub_role TEXT,
                PRIMARY KEY (artist_id, media_file_id, role, sub_role));
             CREATE TABLE media_file_tags (media_file_id TEXT, tag_id TEXT, PRIMARY KEY (media_file_id, tag_id));
