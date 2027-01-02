#include <err.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

#define MAX 4096

int main(void) {
    char *args[MAX] = { "emerge", "-avn" };
    char *line = NULL;
    size_t n = 2, cap = 0;

    FILE *f = fopen("world", "r");
    if (!f) err(1, "%s", "world");

    while (getline(&line, &cap, f) != -1) {
        char *p = line + strspn(line, " \t");
        p[strcspn(p, " \t\r\n#")] = '\0';
        if (!*p) continue;
        if (n == MAX - 1) errx(1, "%s: too many atoms", "world");
        if (!(args[n++] = strdup(p))) err(1, "strdup");
    }
    if (ferror(f)) err(1, "%s", "world");
    if (n == 2) errx(1, "%s: no atoms", "world");
    fclose(f);

    args[n] = NULL;
    execvp(args[0], args);
    err(1, "emerge");
}
