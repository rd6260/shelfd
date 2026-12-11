-- Pages are read straight from the source archive on demand (one seek + read
-- per page); there is no server-side extraction cache.
DROP TABLE page_cache;
