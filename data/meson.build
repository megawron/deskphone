desktop_file = i18n.merge_file(
  input: 'com.martingawron.Deskphone.desktop.in',
  output: 'com.martingawron.Deskphone.desktop',
  type: 'desktop',
  po_dir: meson.project_source_root() / 'po',
  install: true,
  install_dir: datadir / 'applications',
)

desktop_utils = find_program('desktop-file-validate', required: false)
if desktop_utils.found()
  test(
    'validate-desktop',
    desktop_utils,
    args: [desktop_file],
  )
endif

appstream_file = i18n.merge_file(
  input: 'com.martingawron.Deskphone.metainfo.xml.in',
  output: 'com.martingawron.Deskphone.metainfo.xml',
  po_dir: meson.project_source_root() / 'po',
  install: true,
  install_dir: datadir / 'metainfo',
)

appstreamcli = find_program('appstreamcli', required: false)
if appstreamcli.found()
  test(
    'validate-metainfo',
    appstreamcli,
    args: ['validate', '--no-net', '--explain', appstream_file],
  )
endif

install_data(
  'icons/hicolor/scalable/apps/com.martingawron.Deskphone.svg',
  install_dir: datadir / 'icons' / 'hicolor' / 'scalable' / 'apps',
)

install_data(
  'icons/hicolor/symbolic/apps/com.martingawron.Deskphone-symbolic.svg',
  install_dir: datadir / 'icons' / 'hicolor' / 'symbolic' / 'apps',
)

install_data(
  'icons/hicolor/scalable/actions/paper-plane-symbolic.svg',
  install_dir: datadir / 'icons' / 'hicolor' / 'scalable' / 'actions',
)
