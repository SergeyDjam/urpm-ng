/*
 * librpm transaction shim for urpm-ng (ROSA rpm 5.4 API).
 *
 * The rpm CLI adapters shell out; this shim uses librpm directly so the
 * transaction has the correct RPMDB indexes, scriptlet handling and locks.
 *
 * Install and erase elements are added to one transaction set and ordered
 * together. This matters for upgrades and obsoletes: erasing first and
 * installing afterwards would run scriptlets and file disposition in the
 * wrong order.
 */

/* rpm5 headers assume the CLI's usual prelude. */
#include <sys/types.h>
#include <sys/time.h>
#include <stdint.h>

#include <rpm/rpmcli.h>
#include <rpm/rpmcb.h>
#include <rpm/rpmdb.h>
#include <rpm/rpmio.h>
#include <rpm/pkgio.h>
#include <rpm/rpmts.h>

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void set_error(char *error, int error_len, const char *text, int rc) {
    if (!error || error_len <= 0) {
        return;
    }
    snprintf(error, (size_t)error_len, "%s (rc=%d)", text, rc);
}

static void set_error_name(char *error, int error_len, const char *text,
                           const char *name, int rc) {
    if (!error || error_len <= 0) {
        return;
    }
    snprintf(error, (size_t)error_len, "%s %s (rc=%d)", text, name, rc);
}

/* librpm requires a notify callback to open the package payload before
 * running the transaction. Only the file open/close callbacks matter here. */
static FD_t notify_fd = NULL;

static void close_notify_fd(void) {
    if (notify_fd) {
        Fclose(notify_fd);
        notify_fd = NULL;
    }
}

static void *urpm_notify(const void *arg,
                         const rpmCallbackType what,
                         const rpmuint64_t amount,
                         const rpmuint64_t total,
                         fnpyKey key,
                         void *data) {
    (void)arg;
    (void)amount;
    (void)total;
    (void)data;

    switch (what) {
    case RPMCALLBACK_INST_OPEN_FILE:
        close_notify_fd();
        if (!key) {
            return NULL;
        }
        notify_fd = Fopen((const char *)key, "r.ufdio");
        return notify_fd;
    case RPMCALLBACK_INST_CLOSE_FILE:
        close_notify_fd();
        return NULL;
    default:
        return NULL;
    }
}

int urpm_librpm_run(const char *root,
                    int test, int justdb, int noscripts, int nodeps,
                    int excludedocs, int replacepkgs, int replacefiles,
                    int oldpackage,
                    const char *const *installs, int install_count,
                    const char *const *erases, int erase_count,
                    char *error, int error_len) {
    if (error && error_len > 0) {
        error[0] = '\0';
    }

    /* nodeps is enforced by urpm-ng before the transaction is built; librpm
     * must not re-run dependency checks here. */
    (void)nodeps;

    if (install_count == 0 && erase_count == 0) {
        return 0;
    }

    rpmcliConfigured();

    rpmts ts = rpmtsCreate();
    if (!ts) {
        set_error(error, error_len, "rpmtsCreate failed", -1);
        return -1;
    }

    if (root && *root) {
        rpmtsSetRootDir(ts, root);
    }

    rpmtransFlags trans_flags = 0;
    if (test) {
        trans_flags |= RPMTRANS_FLAG_TEST;
    }
    if (justdb) {
        trans_flags |= RPMTRANS_FLAG_JUSTDB;
    }
    if (noscripts) {
        trans_flags |= RPMTRANS_FLAG_NOSCRIPTS;
    }
    if (excludedocs) {
        trans_flags |= RPMTRANS_FLAG_NODOCS;
    }
    rpmtsSetFlags(ts, trans_flags);
    rpmtsSetNotifyCallback(ts, urpm_notify, NULL);

    /* urpm-ng verifies package signatures separately (sig-rpmcli), so the
     * librpm transaction must not repeat digest/signature/header checks. */
    rpmtsSetVSFlags(ts,
                    RPMVSF_NOHDRCHK |
                    RPMVSF_NOSHA1HEADER | RPMVSF_NOMD5HEADER |
                    RPMVSF_NODSAHEADER | RPMVSF_NORSAHEADER |
                    RPMVSF_NOSHA1 | RPMVSF_NOMD5 |
                    RPMVSF_NODSA | RPMVSF_NORSA);

    rpmprobFilterFlags prob_filter = 0;
    if (replacepkgs) {
        prob_filter |= RPMPROB_FILTER_REPLACEPKG;
    }
    if (replacefiles) {
        prob_filter |= RPMPROB_FILTER_REPLACENEWFILES |
                       RPMPROB_FILTER_REPLACEOLDFILES;
    }
    if (oldpackage) {
        prob_filter |= RPMPROB_FILTER_OLDPACKAGE;
    }

    /* Add erase elements first so one transaction contains both sides.
     * urpm identifies erasures by NVRA (without epoch), exactly like
     * URPM::Transaction->remove() in the reference implementation. */
    for (int i = 0; i < erase_count; i++) {
        const char *key = erases[i];
        rpmmi mi = rpmtsInitIterator(ts, RPMTAG_NVRA, key, 0);
        if (!mi) {
            set_error_name(error, error_len, "cannot find installed package",
                           key, -1);
            rpmtsFree(ts);
            return -1;
        }

        int matched = 0;
        Header h;
        while ((h = rpmmiNext(mi)) != NULL) {
            uint32_t instance = rpmmiInstance(mi);
            /* rpmmiNext() returns a header owned by the iterator; the
             * transaction element takes its own reference. */
            int rc = rpmtsAddEraseElement(ts, h, instance);
            if (rc != 0) {
                rpmmiFree(mi);
                set_error_name(error, error_len, "rpmtsAddEraseElement failed",
                               key, rc);
                rpmtsFree(ts);
                return rc;
            }
            matched++;
        }
        rpmmiFree(mi);

        if (matched == 0) {
            set_error_name(error, error_len, "package is not installed",
                           key, -1);
            rpmtsFree(ts);
            return -1;
        }
    }

    for (int i = 0; i < install_count; i++) {
        const char *path = installs[i];
        FD_t fd = Fopen(path, "r.ufdio");
        if (!fd) {
            set_error_name(error, error_len, "cannot open package", path, -1);
            rpmtsFree(ts);
            return -1;
        }

        Header h = NULL;
        rpmRC rc = rpmReadPackageFile(ts, fd, path, &h);
        Fclose(fd);
        if (rc != RPMRC_OK && rc != RPMRC_NOKEY && rc != RPMRC_NOTTRUSTED) {
            set_error_name(error, error_len, "rpmReadPackageFile failed", path,
                           rc);
            if (h) {
                headerFree(h);
            }
            rpmtsFree(ts);
            return (int)rc;
        }
        if (!h) {
            set_error_name(error, error_len, "package header is missing", path,
                           -1);
            rpmtsFree(ts);
            return -1;
        }

        int art = rpmtsAddInstallElement(ts, h, (fnpyKey)path, 1, NULL);
        headerFree(h);
        if (art != 0) {
            set_error_name(error, error_len, "rpmtsAddInstallElement failed",
                           path, art);
            rpmtsFree(ts);
            return art;
        }
    }

    int order_rc = rpmtsOrder(ts);
    if (order_rc != 0) {
        set_error(error, error_len, "rpmtsOrder failed", order_rc);
        rpmtsFree(ts);
        return order_rc;
    }
    /* Drop dependency sets and package indices, as rpmInstall() does. */
    rpmtsClean(ts);

    int rc = rpmtsRun(ts, NULL, prob_filter);
    close_notify_fd();
    if (rc != 0) {
        set_error(error, error_len, "rpmtsRun failed", rc);
        rpmtsFree(ts);
        return rc;
    }

    rpmtsFree(ts);
    return 0;
}
