%define	debug %nil
%define debug_package %nil
%define	rustver 1.95.0

%global proxy $(echo ${PROXY:-0})
%define optproxy %{?proxy:--proxy %{proxy}}

%define ssl_ver openssl3.3

Name:		urpm-ng
Version:	0.1.0
Release:	1
Summary:	URPM on rust
URL:		https://r11.org.ru
Source0:	%{name}-%{version}.tar.gz
License:	GPLv2+
Group:		Development/Other
BuildRequires:	curl
BuildRequires:	cmake
BuildRequires:	git-core
BuildRequires:	upx
BuildRequires:	mold
BuildRequires:	rustup
%if %{mdvver} > 201610
BuildRequires:  rust <= %{rustver}
BuildRequires:  cargo
%endif
#BuildRequires:  pkgconfig(dbus-1)
#BuildRequires:  pkgconfig(libsystemd)
BuildRequires:  pkgconfig(%{ssl_ver})
#BuildRequires:  protobuf-compiler
BuildRequires:  db5.2-devel
BuildRequires:  db52-utils
BuildRequires:  rpm-devel



%description
URPM on rust

%prep
#setup -q

%if %{mdvver} <= 201610
rustup-init -y --profile default --default-toolchain %{rustver}
%endif

%build
%if %{mdvver} <= 201610
source "$HOME/.cargo/env"
%endif

export OPENSSL_DIR=/opt/%{ssl_ver}
export OPENSSL_LIB_DIR=/opt/%{ssl_ver}/%{_lib}
export OPENSSL_INCLUDE_DIR=/opt/%{ssl_ver}/include
export PKG_CONFIG_PATH=/opt/%{ssl_ver}/%{_lib}/pkgconfig

export RUSTFLAGS="-Clink-arg=-Wl,-rpath-link=/%{_lib} -Clink-arg=-Wl,-rpath-link=%{_libdir} -Clink-arg=-B%{_bindir}/mold"

cargo build --release

%install
install -Dm0755 target/release/%{name} %{buildroot}%{_bindir}/%{name}


%files
%doc README.md CHANGELOG.md LICENSE*
%{_bindir}/%{name}
