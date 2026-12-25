// The functions of rust/ios/src/lib.rs, for SharD.swift.
#pragma once

char *shard_start(const char *dir);
void shard_wake(void);
char *shard_status(void);
void shard_free(char *s);
