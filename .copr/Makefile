# COPR builds the source package from this repository with
# `make -f .copr/Makefile srpm outdir=...`; everything else is in the justfile.
.PHONY: srpm
srpm:
	dnf -y install --setopt=install_weak_deps=False git just rpm-build
	git config --global --add safe.directory '*'
	just srpm "$(outdir)"
