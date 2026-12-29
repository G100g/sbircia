# Copr "make srpm" build (https://docs.copr.fedorainfracloud.org/user_documentation.html).
# Copr runs `make -f .copr/Makefile srpm outdir=... spec=...` as root in a Fedora chroot with
# network access, in the cloned repository. The release workflow starts it through the
# project's custom webhook once a v* tag is pushed.
#
# It builds the latest v* tag, with that tag's spec, so a build started from main never
# packages unreleased code; REF=<commit> builds something else.
spec ?= packaging/fedora/sbircia.spec
outdir ?= .

srpm:
	dnf -y install cargo git rpm-build redhat-rpm-config rust-srpm-macros tar gzip
	git config --global --add safe.directory "$$(pwd)"
	git fetch --tags --unshallow 2>/dev/null || git fetch --tags 2>/dev/null || true
	ref="$${REF:-$$(git describe --tags --abbrev=0 --match 'v*' 2>/dev/null || echo HEAD)}"; \
	echo "Building $$ref"; \
	git show "$$ref:$(spec)" > "$(outdir)/sbircia.spec"; \
	REF="$$ref" packaging/make-dist.sh "$(outdir)"; \
	rpmbuild -bs "$(outdir)/sbircia.spec" \
	    --define "_sourcedir $(outdir)" --define "_srcrpmdir $(outdir)"
