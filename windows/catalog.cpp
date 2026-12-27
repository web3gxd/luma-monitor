#include <windows.h>
#include <winsqlite/winsqlite3.h>
#include <jni.h>
#include <memory>

// This connection is never used for writes. Only match the selected directory and original RAWs.
extern "C" JNIEXPORT jboolean JNICALL Java_dev_luma_monitor_Catalog_read(
    JNIEnv* env, jobject self, jstring uri, jstring folder) {
    sqlite3* db = nullptr;
    auto name = env->GetStringUTFChars(uri, nullptr);
    if (!name) return false;
    int rc = sqlite3_open_v2(name, &db, SQLITE_OPEN_READONLY | SQLITE_OPEN_URI, nullptr);
    env->ReleaseStringUTFChars(uri, name);
    std::unique_ptr<sqlite3, decltype(&sqlite3_close)> connection(db, sqlite3_close);
    if (rc != SQLITE_OK || sqlite3_db_readonly(db,"main") != 1) return false;
    int budget = 10000;
    sqlite3_progress_handler(db,1000,[](void* p){return --*static_cast<int*>(p)<=0 ? 1 : 0;}, &budget);
    const char* sql =
        "SELECT f.baseName, i.rating, i.pick FROM Adobe_images i "
        "JOIN AgLibraryFile f ON f.id_local=i.rootFile "
        "JOIN AgLibraryFolder d ON d.id_local=f.folder "
        "JOIN AgLibraryRootFolder r ON r.id_local=d.rootFolder "
        "WHERE i.masterImage IS NULL AND f.extension='ARW' COLLATE NOCASE "
        "AND rtrim(replace(r.absolutePath||coalesce(d.pathFromRoot,''),'\\','/'),'/')=? COLLATE NOCASE";
    sqlite3_stmt* q = nullptr;
    if (sqlite3_prepare_v2(db, sql, -1, &q, nullptr)!=SQLITE_OK) return false;
    std::unique_ptr<sqlite3_stmt, decltype(&sqlite3_finalize)> statement(q, sqlite3_finalize);
    auto dir = env->GetStringChars(folder,nullptr);
    if (!dir) return false;
    rc = sqlite3_bind_text16(q, 1, dir, env->GetStringLength(folder)*2, SQLITE_TRANSIENT);
    env->ReleaseStringChars(folder,dir);
    if (rc!=SQLITE_OK) return false;
    auto put = env->GetMethodID(env->GetObjectClass(self),"accept","(Ljava/lang/String;II)V");
    if (!put) return false;
    while ((rc=sqlite3_step(q))==SQLITE_ROW) {
        auto key = static_cast<const jchar*>(sqlite3_column_text16(q,0));
        if (!key) return false;
        auto id = env->NewString(key,sqlite3_column_bytes16(q,0)/2);
        if (!id) return false;
        env->CallVoidMethod(self,put,id,sqlite3_column_int(q,1),sqlite3_column_int(q,2));
        env->DeleteLocalRef(id);
        if (env->ExceptionCheck()) return false;
    }
    return rc==SQLITE_DONE;
}
