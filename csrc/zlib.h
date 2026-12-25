/*
 * texpeek: a lightweight PDF viewer for LaTeX previews.
 * Copyright (C) 2026 EvanMa1 and texpeek contributors
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Stands in for zlib.h when compiling the SyncTeX parser. The parser reads
 * its file through the gz* functions declared here; texpeek implements them
 * in src/synctex.rs on top of a file it has already read and decompressed.
 * The names are prefixed so that they cannot clash with a real zlib.
 */
#ifndef TEXPEEK_ZLIB_H
#define TEXPEEK_ZLIB_H

#define Z_ERRNO (-1)

typedef long z_off_t;
typedef struct texpeek_gz *gzFile;

#define gzopen texpeek_gzopen
#define gzread texpeek_gzread
#define gzclose texpeek_gzclose
#define gzerror texpeek_gzerror
#define gzseek texpeek_gzseek
#define gztell texpeek_gztell
#define gzwrite texpeek_gzwrite

gzFile gzopen(const char *path, const char *mode);
int gzread(gzFile file, void *buf, unsigned len);
int gzclose(gzFile file);
const char *gzerror(gzFile file, int *errnum);
z_off_t gzseek(gzFile file, z_off_t offset, int whence);
z_off_t gztell(gzFile file);
int gzwrite(gzFile file, const void *buf, unsigned len);

#endif
