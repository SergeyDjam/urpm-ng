/*
 * Minimal Berkeley DB cursor shim for the rpm5 Packages database.
 *
 * All BDB API details stay in C; Rust only receives key/value byte ranges.
 *
 * Read-only access must also work for unprivileged users. The RPMDB
 * environment is usually writable only by root, so try private in-memory
 * environments first and fall back to a standalone database open.
 */

#include <db.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    DB_ENV *env;
    DB *db;
    DBC *cursor;
    char error[512];
} urpm_bdb;

static void set_db_error(urpm_bdb *h, const char *what, int ret) {
    if (!h) {
        return;
    }
    snprintf(h->error, sizeof(h->error), "%s: %s", what, db_strerror(ret));
}

/* BDB prints failed speculative opens to stderr; keep CLI output clean. */
static void ignore_bdb_error(const DB_ENV *env, const char *prefix,
                             const char *message) {
    (void)env;
    (void)prefix;
    (void)message;
}

static int open_private_env(urpm_bdb *h, const char *home) {
    static const u_int32_t flag_sets[] = {
        DB_INIT_MPOOL | DB_PRIVATE,
        DB_INIT_MPOOL | DB_INIT_LOCK | DB_PRIVATE,
        DB_INIT_MPOOL | DB_INIT_LOCK | DB_INIT_LOG | DB_INIT_TXN | DB_PRIVATE,
        DB_INIT_MPOOL,
        DB_INIT_MPOOL | DB_INIT_LOCK | DB_INIT_LOG | DB_INIT_TXN,
    };
    int last = 0;

    for (size_t i = 0; i < sizeof(flag_sets) / sizeof(flag_sets[0]); i++) {
        if (h->env) {
            h->env->close(h->env, 0);
            h->env = NULL;
        }
        int ret = db_env_create(&h->env, 0);
        if (ret != 0) {
            last = ret;
            continue;
        }
        h->env->set_errcall(h->env, ignore_bdb_error);
        ret = h->env->open(h->env, home, flag_sets[i], 0);
        if (ret == 0) {
            h->error[0] = '\0';
            return 0;
        }
        last = ret;
    }

    if (h->env) {
        h->env->close(h->env, 0);
        h->env = NULL;
    }
    return last;
}

static int open_packages(urpm_bdb *h) {
    int ret = db_create(&h->db, h->env, 0);
    if (ret != 0) {
        set_db_error(h, "db_create", ret);
        return -1;
    }
    ret = h->db->open(h->db, NULL, "Packages", NULL, DB_BTREE, DB_RDONLY, 0);
    if (ret != 0) {
        set_db_error(h, "DB->open(Packages)", ret);
        return -1;
    }
    ret = h->db->cursor(h->db, NULL, &h->cursor, 0);
    if (ret != 0) {
        set_db_error(h, "DB->cursor", ret);
        return -1;
    }
    return 0;
}

urpm_bdb *urpm_bdb_open(const char *home) {
    urpm_bdb *h = calloc(1, sizeof(*h));
    if (!h) {
        return NULL;
    }

    int env_ret = open_private_env(h, home);
    if (env_ret == 0) {
        open_packages(h);
        return h;
    }

    /*
     * No usable environment (for example, no permission to create region
     * files). A standalone btree open does not need shared regions.
     */
    h->env = NULL;
    char path[4096];
    if (snprintf(path, sizeof(path), "%s/Packages", home) >= (int)sizeof(path)) {
        snprintf(h->error, sizeof(h->error), "RPMDB path is too long");
        return h;
    }

    int ret = db_create(&h->db, NULL, 0);
    if (ret != 0) {
        set_db_error(h, "db_create(standalone)", ret);
        return h;
    }
    ret = h->db->open(h->db, NULL, path, NULL, DB_BTREE, DB_RDONLY, 0);
    if (ret != 0) {
        set_db_error(h, "DB->open(standalone Packages)", ret);
        return h;
    }
    ret = h->db->cursor(h->db, NULL, &h->cursor, 0);
    if (ret != 0) {
        set_db_error(h, "DB->cursor(standalone)", ret);
        return h;
    }

    h->error[0] = '\0';
    return h;
}

int urpm_bdb_next(urpm_bdb *h, const void **key, int *keylen,
                  const void **val, int *vallen) {
    DBT k;
    DBT v;
    int ret;

    if (!h || !h->cursor) {
        return -1;
    }

    memset(&k, 0, sizeof(k));
    memset(&v, 0, sizeof(v));
    ret = h->cursor->get(h->cursor, &k, &v, DB_NEXT);
    if (ret == DB_NOTFOUND) {
        return 0;
    }
    if (ret != 0) {
        set_db_error(h, "DBC->get", ret);
        return -1;
    }

    *key = k.data;
    *keylen = (int)k.size;
    *val = v.data;
    *vallen = (int)v.size;
    return 1;
}

const char *urpm_bdb_error(const urpm_bdb *h) {
    if (!h) {
        return "null Berkeley DB handle";
    }
    return h->error;
}

void urpm_bdb_close(urpm_bdb *h) {
    if (!h) {
        return;
    }
    if (h->cursor) {
        h->cursor->close(h->cursor);
    }
    if (h->db) {
        h->db->close(h->db, 0);
    }
    if (h->env) {
        h->env->close(h->env, 0);
    }
    free(h);
}
