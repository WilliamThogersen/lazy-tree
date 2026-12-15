<?php
$base = 'vendor/magento/magento2-base';
$json = is_file("$base/composer.json") ? json_decode((string) file_get_contents("$base/composer.json"), true) : null;
if (!is_array($json)) {
    fwrite(STDERR, "lazy-tree: no $base/composer.json; Magento's base files were not deployed\n");
    exit(0);
}
$copied = 0;
$copy = function (string $from, string $to) use (&$copied): void {
    if (file_exists($to) || is_link($to)) {
        return;
    }
    if (!is_dir(dirname($to))) {
        mkdir(dirname($to), 0777, true);
    }
    if (copy($from, $to)) {
        chmod($to, fileperms($from) & 0777);
        $copied++;
    }
};
foreach ($json['extra']['map'] ?? [] as $entry) {
    [$source, $target] = $entry;
    $from = "$base/$source";
    if (is_file($from)) {
        $copy($from, $target);
    } elseif (is_dir($from)) {
        $files = new RecursiveIteratorIterator(new RecursiveDirectoryIterator($from, FilesystemIterator::SKIP_DOTS));
        foreach ($files as $file) {
            if ($file->isFile()) {
                $copy($file->getPathname(), $target . substr($file->getPathname(), strlen($from)));
            }
        }
    }
}
foreach ($json['extra']['chmod'] ?? [] as $mode) {
    if (isset($mode['path'], $mode['mask']) && is_file($mode['path'])) {
        chmod($mode['path'], octdec($mode['mask']));
    }
}
echo "lazy-tree: deployed $copied Magento base file(s) from $base\n";
